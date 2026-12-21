//! Cross-platform Xiaomi Lyra identity, pure-Rust P-256 device certificates, and multi-account store.
use super::http::{account_post, required};
use crate::{
    Result,
    common::{ensure_private_dir_sync, epoch_secs, save_private, write_private_file_sync},
};
use anyhow::{Context, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use der::{
    Any, Decode, DecodePem, Encode, EncodePem, Tag, Tagged,
    asn1::{BitString, SetOfVec, Utf8StringRef},
    oid::ObjectIdentifier,
    pem::LineEnding,
};
use ecdsa::signature::{Signer, Verifier};
use p256::ecdsa::{DerSignature, SigningKey, VerifyingKey};
use pkcs8::{DecodePrivateKey, EncodePrivateKey};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use spki::{AlgorithmIdentifierOwned, DecodePublicKey, EncodePublicKey, SubjectPublicKeyInfoOwned};
use std::{
    path::{Path, PathBuf},
    time::SystemTime,
};
use x509_cert::{
    Certificate,
    attr::AttributeTypeAndValue,
    name::{RdnSequence, RelativeDistinguishedName},
    request::{CertReq, CertReqInfo, Version as CsrVersion},
};

const OID_CN: ObjectIdentifier = ObjectIdentifier::new_unwrap("2.5.4.3");
const OID_ECDSA_WITH_SHA256: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.10045.4.3.2");

fn device_subject(uid: &str, device_id: &str, device_type: u32) -> String {
    let device = URL_SAFE_NO_PAD.encode(Sha256::digest(device_id.as_bytes()));
    let account = URL_SAFE_NO_PAD.encode(Sha256::digest(format!("{device}{uid}").as_bytes()));
    format!("lyra.{account}.{device}.{device_type}")
}

fn validate_dates(cert: &Certificate) -> Result<()> {
    let now = SystemTime::now();
    let nb = cert.tbs_certificate.validity.not_before.to_system_time();
    let na = cert.tbs_certificate.validity.not_after.to_system_time();
    ensure!(
        now >= nb && now <= na,
        "account certificate is expired or not yet valid"
    );
    Ok(())
}

pub(crate) fn extract_common_name(cert: &Certificate) -> Result<String> {
    for rdn in &cert.tbs_certificate.subject.0 {
        for atv in rdn.0.iter() {
            if atv.oid == OID_CN {
                let tag = atv.value.tag();
                if matches!(
                    tag,
                    Tag::Utf8String | Tag::PrintableString | Tag::Ia5String | Tag::TeletexString
                ) {
                    return Ok(std::str::from_utf8(atv.value.value())?.to_owned());
                }
                return Ok(String::from_utf8_lossy(atv.value.value()).into_owned());
            }
        }
    }
    anyhow::bail!("certificate missing CN")
}

pub(crate) fn extract_verifying_key(cert: &Certificate) -> Result<VerifyingKey> {
    let spki_der = cert.tbs_certificate.subject_public_key_info.to_der()?;
    VerifyingKey::from_public_key_der(&spki_der)
        .map_err(|e| anyhow::anyhow!("invalid peer P-256 public key in cert: {e}"))
}

pub(crate) fn verify_cert_signature(cert: &Certificate, issuer_key: &VerifyingKey) -> Result<()> {
    let tbs_der = cert.tbs_certificate.to_der()?;
    let sig_bytes = cert
        .signature
        .as_bytes()
        .context("certificate signature not byte-aligned")?;
    let sig = DerSignature::from_bytes(sig_bytes)
        .map_err(|e| anyhow::anyhow!("invalid DER ECDSA signature in cert: {e}"))?;
    issuer_key
        .verify(&tbs_der, &sig)
        .map_err(|e| anyhow::anyhow!("certificate signature verification failed: {e}"))?;
    Ok(())
}

pub(crate) fn build_csr_pem(cn: &str, signing_key: &SigningKey) -> Result<String> {
    // Xiaomi's native CN exceeds X.520's 64-character PrintableString limit, so use UTF8String.
    let cn_val = Any::from(Utf8StringRef::new(cn)?);
    let atv = AttributeTypeAndValue {
        oid: OID_CN,
        value: cn_val,
    };
    let mut rdn_set = SetOfVec::new();
    rdn_set.insert(atv)?;
    let subject = RdnSequence(vec![RelativeDistinguishedName(rdn_set)]);

    let verifying_key = signing_key.verifying_key();
    let spki_doc = verifying_key
        .to_public_key_der()
        .map_err(|e| anyhow::anyhow!("encode SPKI failed: {e}"))?;
    let spki = SubjectPublicKeyInfoOwned::from_der(spki_doc.as_bytes())?;

    let info = CertReqInfo {
        version: CsrVersion::V1,
        subject,
        public_key: spki,
        attributes: Default::default(),
    };
    let info_der = info.to_der()?;
    let sig: DerSignature = signing_key.sign(&info_der);
    let csr = CertReq {
        info,
        algorithm: AlgorithmIdentifierOwned {
            oid: OID_ECDSA_WITH_SHA256,
            parameters: None,
        },
        signature: BitString::from_bytes(&sig.to_bytes())?,
    };
    Ok(csr.to_pem(LineEnding::LF)?)
}

/// Supported local PC identity profiles (`PC(4)` and `OTHER_PC(21)` coexist equally).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceProfile {
    #[default]
    Pc,
    OtherPc,
}

impl DeviceProfile {
    pub fn device_type(self) -> u32 {
        match self {
            Self::Pc => Account::PC_DEVICE_TYPE,
            Self::OtherPc => Account::OTHER_PC_DEVICE_TYPE,
        }
    }

    pub fn from_device_type(device_type: u32) -> Option<Self> {
        match device_type {
            Account::PC_DEVICE_TYPE => Some(Self::Pc),
            Account::OTHER_PC_DEVICE_TYPE => Some(Self::OtherPc),
            _ => None,
        }
    }

    pub fn slug(self) -> &'static str {
        match self {
            Self::Pc => "pc",
            Self::OtherPc => "other-pc",
        }
    }

    pub fn parse_slug(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "pc" | "4" => Some(Self::Pc),
            "other_pc" | "other-pc" | "21" => Some(Self::OtherPc),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Pc => "PC (4)",
            Self::OtherPc => "OTHER_PC (21)",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ServiceRegion {
    #[default]
    Cn,
    Sg,
    De,
    Ru,
    I2,
    Us,
}

impl ServiceRegion {
    pub fn slug(self) -> &'static str {
        match self {
            Self::Cn => "cn",
            Self::Sg => "sg",
            Self::De => "de",
            Self::Ru => "ru",
            Self::I2 => "i2",
            Self::Us => "us",
        }
    }

    pub fn parse_slug(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "cn" => Some(Self::Cn),
            "sg" | "global" => Some(Self::Sg),
            "de" | "eu" => Some(Self::De),
            "ru" => Some(Self::Ru),
            "i2" | "in" => Some(Self::I2),
            "us" => Some(Self::Us),
            _ => None,
        }
    }

    pub fn idm_origin(self) -> &'static str {
        match self {
            Self::Cn => "https://idm.api.io.mi.com",
            Self::Sg => "https://sg-idm.api.io.mi.com",
            Self::De => "https://de-idm.api.io.mi.com",
            Self::Ru => "https://ru-idm.api.io.mi.com",
            Self::I2 => "https://i2-idm.api.io.mi.com",
            Self::Us => "https://us-idm.api.io.mi.com",
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Credentials {
    pub sid: String,
    pub user_id: String,
    pub c_user_id: String,
    pub security: String,
    pub service_token: String,
    #[serde(default)]
    pub region: ServiceRegion,
}

impl Credentials {
    pub async fn load(directory: impl AsRef<Path>) -> Result<Self> {
        let bytes = tokio::fs::read(directory.as_ref().join("credentials.json"))
            .await
            .context("read account credentials")?;
        Ok(serde_json::from_slice(&bytes)?)
    }

    pub fn cookie(&self) -> String {
        format!(
            "serviceToken={}; cUserId={}",
            self.service_token, self.c_user_id
        )
    }
}

#[derive(Clone)]
pub struct Account {
    pub directory: PathBuf,
    pub uid: String,
    pub device_id: String,
    pub device_type: u32,
    pub region: ServiceRegion,
    pub pkey: SigningKey,
    pub cert2: Certificate,
    pub cert3: Certificate,
}

impl Account {
    pub const PC_DEVICE_TYPE: u32 = 4;
    pub const OTHER_PC_DEVICE_TYPE: u32 = 21;

    pub fn profile(&self) -> DeviceProfile {
        DeviceProfile::from_device_type(self.device_type).unwrap_or(DeviceProfile::Pc)
    }

    pub fn account_key(&self) -> String {
        format!("{}-{}", self.uid, self.profile().slug())
    }

    pub async fn load_profile(
        directory: impl AsRef<Path>,
        expected: DeviceProfile,
    ) -> Result<Self> {
        let account = Self::load(directory).await?;
        ensure!(
            account.profile() == expected,
            "profile in directory is {}, expected {}",
            account.profile().label(),
            expected.label()
        );
        Ok(account)
    }

    pub async fn load(directory: impl AsRef<Path>) -> Result<Self> {
        let directory = directory.as_ref().to_path_buf();
        let credentials = Credentials::load(&directory).await?;
        ensure!(
            credentials.sid == "miconnect",
            "device certificate requires a miconnect account directory"
        );
        let device: serde_json::Value =
            serde_json::from_slice(&tokio::fs::read(directory.join("device.json")).await?)?;
        let device_id = required(&device, "device_id")?.to_string();
        let device_type = device["device_type"]
            .as_u64()
            .context("missing device_type")? as u32;
        ensure!(
            matches!(
                device_type,
                Self::PC_DEVICE_TYPE | Self::OTHER_PC_DEVICE_TYPE
            ),
            "local profile must be PC (4) or OTHER_PC (21)"
        );
        let key_pem = tokio::fs::read_to_string(directory.join("device-key.pem")).await?;
        let pkey = SigningKey::from_pkcs8_pem(&key_pem)
            .map_err(|e| anyhow::anyhow!("failed to parse PKCS#8 device private key: {e}"))?;
        let cert2 = Certificate::from_pem(&tokio::fs::read(directory.join("cert2.pem")).await?)?;
        let cert3 = Certificate::from_pem(&tokio::fs::read(directory.join("cert3.pem")).await?)?;
        let account = Self {
            directory,
            uid: credentials.user_id,
            device_id,
            device_type,
            region: credentials.region,
            pkey,
            cert2,
            cert3,
        };
        account.validate()?;
        Ok(account)
    }

    pub fn short_id(&self) -> String {
        hex::encode_upper(Sha256::digest(self.device_id.as_bytes()))[..8].to_string()
    }

    pub fn full_id(&self) -> String {
        hex::encode_upper(Sha256::digest(self.device_id.as_bytes()))
    }

    pub fn account_id(&self) -> String {
        hex::encode_upper(Sha256::digest(self.uid.as_bytes()))
    }

    pub(crate) fn validate_peer_certificate(
        &self,
        cert: &Certificate,
        peer_type: u32,
        expected_short: Option<&str>,
    ) -> Result<String> {
        validate_dates(cert)?;
        let account_public = extract_verifying_key(&self.cert2)?;
        verify_cert_signature(cert, &account_public)
            .context("invalid peer certificate account signature")?;
        let cn = extract_common_name(cert)?;
        let parts: Vec<_> = cn.split('.').collect();
        ensure!(
            (parts.len() == 4 || parts.len() == 5)
                && parts[0] == "lyra"
                && parts[3].parse::<u32>()? == peer_type,
            "peer certificate device type mismatch"
        );
        ensure!(
            parts[1]
                == URL_SAFE_NO_PAD.encode(Sha256::digest(
                    format!("{}{}", parts[2], self.uid).as_bytes()
                )),
            "peer does not belong to the same Xiaomi account"
        );
        ensure!(
            parts.len() != 5 || parts[4].parse::<u32>()? & 1 == 0,
            "peer requested unsupported IoT certificate branch"
        );
        let short = hex::encode_upper(URL_SAFE_NO_PAD.decode(parts[2])?);
        ensure!(short.len() >= 8, "certificate device hash is too short");
        let short = short[..8].to_owned();
        if let Some(expected) = expected_short {
            ensure!(
                expected == short,
                "peer certificate does not match Physical identity"
            );
        }
        Ok(short)
    }

    fn peer_certificate_path(&self, peer_short: &str, peer_type: u32) -> Result<PathBuf> {
        ensure!(
            peer_short.len() == 8 && peer_short.bytes().all(|byte| byte.is_ascii_hexdigit()),
            "invalid cached phone certificate identity"
        );
        Ok(self
            .directory
            .join("peer-certificates")
            .join(format!("{peer_short}-{peer_type}.pem")))
    }

    pub(crate) fn cache_peer_certificate(
        &self,
        cert: &Certificate,
        peer_short: &str,
        peer_type: u32,
    ) -> Result<()> {
        let path = self.peer_certificate_path(peer_short, peer_type)?;
        let pem = cert.to_pem(LineEnding::LF)?;
        write_private_file_sync(&path, pem.as_bytes())
            .context("save verified phone certificate cache")
    }

    pub(crate) fn load_peer_public_key(
        &self,
        peer_short: &str,
        peer_type: u32,
    ) -> Result<Option<VerifyingKey>> {
        let path = self.peer_certificate_path(peer_short, peer_type)?;
        let pem = match std::fs::read(path) {
            Ok(pem) => pem,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error).context("read phone certificate cache"),
        };
        let cert = Certificate::from_pem(&pem).context("parse phone certificate cache")?;
        self.validate_peer_certificate(&cert, peer_type, Some(peer_short))
            .context("cached phone certificate verification failed")?;
        Ok(Some(extract_verifying_key(&cert)?))
    }

    fn validate(&self) -> Result<()> {
        validate_dates(&self.cert2)?;
        validate_dates(&self.cert3)?;
        let name = extract_common_name(&self.cert3)?;
        ensure!(
            name == device_subject(&self.uid, &self.device_id, self.device_type),
            "device certificate does not match local identity"
        );
        let cert_pub = extract_verifying_key(&self.cert3)?;
        ensure!(
            &cert_pub == self.pkey.verifying_key(),
            "device certificate does not match local private key"
        );
        let account_public = extract_verifying_key(&self.cert2)?;
        verify_cert_signature(&self.cert3, &account_public)
            .context("invalid device certificate account signature")?;
        Ok(())
    }

    pub async fn register_profile(
        directory: impl AsRef<Path>,
        profile: DeviceProfile,
    ) -> Result<Self> {
        let directory = directory.as_ref();
        let credentials = Credentials::load(directory).await?;
        ensure!(
            credentials.sid == "miconnect",
            "device registration requires miconnect credentials"
        );
        let device_path = directory.join("device.json");
        if device_path.exists() {
            let existing: serde_json::Value =
                serde_json::from_slice(&tokio::fs::read(&device_path).await?)?;
            let existing_type = existing["device_type"]
                .as_u64()
                .context("missing device_type")? as u32;
            ensure!(
                existing_type == profile.device_type(),
                "directory is already registered as device type {existing_type}"
            );
        }
        let client = Client::new();
        let cert2 = account_post(
            &client,
            &credentials,
            "/appgateway/miot/miconnect_server/MiconnectService/common/lv2Cert",
            b"{}",
        )
        .await?;
        save_private(
            &directory.join("cert2.pem"),
            required(&cert2, "cert")?.as_bytes(),
        )
        .await?;
        if !device_path.exists() {
            let prefix = if cfg!(windows) { "win" } else { "linux" };
            let value = serde_json::json!({
                "device_id": format!("{prefix}-{}", uuid::Uuid::new_v4().simple()),
                "device_type": profile.device_type(),
                "created_epoch": epoch_secs()
            });
            save_private(&device_path, &serde_json::to_vec_pretty(&value)?).await?;
        }
        let device: serde_json::Value =
            serde_json::from_slice(&tokio::fs::read(&device_path).await?)?;
        let device_id = required(&device, "device_id")?;
        let device_type = device["device_type"]
            .as_u64()
            .context("missing device_type")? as u32;
        ensure!(
            matches!(
                device_type,
                Self::PC_DEVICE_TYPE | Self::OTHER_PC_DEVICE_TYPE
            ),
            "local profile must be PC (4) or OTHER_PC (21)"
        );
        let key_path = directory.join("device-key.pem");
        let pkey = if key_path.exists() {
            let pem = tokio::fs::read_to_string(&key_path).await?;
            SigningKey::from_pkcs8_pem(&pem)
                .map_err(|e| anyhow::anyhow!("invalid stored private key: {e}"))?
        } else {
            let pkey = SigningKey::random(&mut rand::rngs::OsRng);
            let pem = pkey
                .to_pkcs8_pem(LineEnding::LF)
                .map_err(|e| anyhow::anyhow!("encode private key PEM failed: {e}"))?;
            save_private(&key_path, pem.as_bytes()).await?;
            pkey
        };
        let csr = build_csr_pem(
            &device_subject(&credentials.user_id, device_id, device_type),
            &pkey,
        )?;
        save_private(&directory.join("device.csr.pem"), csr.as_bytes()).await?;
        let payload = serde_json::json!({
            "did": URL_SAFE_NO_PAD.encode(Sha256::digest(device_id.as_bytes())),
            "deviceType": device_type,
            "csr": csr
        });
        let mut json = serde_json::to_vec(&payload)?;
        json.push(b'\n');
        let cert3 = account_post(
            &client,
            &credentials,
            "/appgateway/miot/miconnect_server/MiconnectService/common/lyra/getCert",
            &json,
        )
        .await?;
        save_private(
            &directory.join("cert3.pem"),
            required(&cert3, "cert")?.as_bytes(),
        )
        .await?;
        Self::load_profile(directory, profile).await
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountRecord {
    pub id: String,
    pub user_id: String,
    pub profile: DeviceProfile,
    #[serde(default)]
    pub region: ServiceRegion,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub avatar_path: Option<PathBuf>,
}

impl AccountRecord {
    pub fn display_name(&self) -> String {
        if self.label.trim().is_empty() {
            format!("UID {}", self.user_id)
        } else {
            self.label.clone()
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct AccountIndex {
    active_id: Option<String>,
    accounts: Vec<AccountRecord>,
}

#[derive(Clone, Debug)]
pub struct AccountStore {
    root: PathBuf,
}

impl AccountStore {
    pub fn default_store() -> Self {
        Self::new(crate::paths::accounts_dir())
    }

    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn account_dir(&self, id: &str) -> Result<PathBuf> {
        validate_account_id(id)?;
        Ok(self.root.join(id))
    }

    fn index_path(&self) -> PathBuf {
        self.root.join("index.json")
    }

    fn load_index(&self) -> Result<AccountIndex> {
        let path = self.index_path();
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Ok(AccountIndex::default());
            }
            Err(err) => return Err(err).context("failed to read multi-account index"),
        };
        serde_json::from_slice(&bytes).context("failed to parse multi-account index.json")
    }

    fn save_index(&self, index: &AccountIndex) -> Result<()> {
        let json = serde_json::to_vec_pretty(index)?;
        write_private_file_sync(&self.index_path(), &json)
            .context("failed to save multi-account index")
    }

    pub fn list(&self) -> Result<Vec<AccountRecord>> {
        Ok(self.load_index()?.accounts)
    }

    pub fn active_id(&self) -> Result<Option<String>> {
        let index = self.load_index()?;
        if let Some(id) = index.active_id
            && index.accounts.iter().any(|rec| rec.id == id)
        {
            return Ok(Some(id));
        }
        Ok(index.accounts.first().map(|rec| rec.id.clone()))
    }

    pub fn get(&self, id: &str) -> Result<Option<AccountRecord>> {
        Ok(self.load_index()?.accounts.into_iter().find(|r| r.id == id))
    }

    pub fn active_record(&self) -> Result<Option<AccountRecord>> {
        let Some(id) = self.active_id()? else {
            return Ok(None);
        };
        self.get(&id)
    }

    pub fn set_active(&self, id: &str) -> Result<AccountRecord> {
        let mut index = self.load_index()?;
        let record = index
            .accounts
            .iter()
            .find(|r| r.id == id)
            .cloned()
            .with_context(|| format!("account record not found: {id}"))?;
        index.active_id = Some(record.id.clone());
        self.save_index(&index)?;
        Ok(record)
    }

    pub fn update_profile(
        &self,
        id: &str,
        label: String,
        avatar_path: Option<PathBuf>,
    ) -> Result<()> {
        let mut index = self.load_index()?;
        if let Some(rec) = index.accounts.iter_mut().find(|r| r.id == id) {
            if !label.trim().is_empty() {
                rec.label = label.trim().to_owned();
            }
            if avatar_path.is_some() {
                rec.avatar_path = avatar_path;
            }
            self.save_index(&index)?;
        }
        Ok(())
    }

    pub fn new_staging_dir(&self) -> Result<PathBuf> {
        let dir = self
            .root
            .join(".staging")
            .join(uuid::Uuid::new_v4().simple().to_string());
        ensure_private_dir_sync(&dir)?;
        Ok(dir)
    }

    pub async fn commit_credentials(
        &self,
        staging_dir: &Path,
        credentials: &Credentials,
        profile: DeviceProfile,
    ) -> Result<AccountRecord> {
        ensure!(
            !credentials.user_id.trim().is_empty(),
            "account credentials missing user_id"
        );
        let id = format!("{}-{}", credentials.user_id.trim(), profile.slug());
        let target_dir = self.account_dir(&id)?;
        ensure_private_dir_sync(&target_dir)?;
        save_private(
            &target_dir.join("credentials.json"),
            &serde_json::to_vec_pretty(credentials)?,
        )
        .await?;
        let _ = tokio::fs::remove_dir_all(staging_dir).await;

        let mut index = self.load_index()?;
        let record = AccountRecord {
            id: id.clone(),
            user_id: credentials.user_id.trim().to_owned(),
            profile,
            region: credentials.region,
            label: String::new(),
            avatar_path: None,
        };
        if let Some(existing) = index.accounts.iter_mut().find(|r| r.id == id) {
            existing.user_id = record.user_id.clone();
            existing.profile = profile;
            existing.region = credentials.region;
        } else {
            index.accounts.push(record.clone());
        }
        index.active_id = Some(id);
        self.save_index(&index)?;
        Ok(record)
    }

    pub async fn complete_login(
        &self,
        staging_dir: &Path,
        credentials: &Credentials,
        profile: DeviceProfile,
    ) -> Result<(AccountRecord, Account)> {
        let record = self
            .commit_credentials(staging_dir, credentials, profile)
            .await?;
        let dir = self.account_dir(&record.id)?;
        let account = Account::register_profile(&dir, profile).await?;
        Ok((record, account))
    }

    pub async fn load_active(&self) -> Result<Option<(AccountRecord, Account)>> {
        let Some(record) = self.active_record()? else {
            return Ok(None);
        };
        let dir = self.account_dir(&record.id)?;
        let account = Account::load_profile(&dir, record.profile).await?;
        Ok(Some((record, account)))
    }

    pub fn remove(&self, id: &str) -> Result<()> {
        let dir = self.account_dir(id)?;
        let mut index = self.load_index()?;
        let before = index.accounts.len();
        index.accounts.retain(|r| r.id != id);
        ensure!(
            index.accounts.len() < before,
            "account record not found: {id}"
        );
        if index.active_id.as_deref() == Some(id) {
            index.active_id = index.accounts.first().map(|r| r.id.clone());
        }
        self.save_index(&index)?;
        if dir.exists() {
            std::fs::remove_dir_all(&dir).context("failed to remove account directory")?;
        }
        Ok(())
    }
}

fn validate_account_id(id: &str) -> Result<()> {
    ensure!(
        !id.is_empty()
            && id != "."
            && id != ".."
            && !id.starts_with('.')
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')),
        "invalid account id: {id}"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csr_allows_long_utf8_cn() {
        let key = SigningKey::random(&mut rand::rngs::OsRng);
        let cn = device_subject("1234567890", "win-0123456789abcdef", 4);
        assert!(cn.len() > 64);
        let pem = build_csr_pem(&cn, &key).expect("CSR generation must succeed");
        assert!(pem.starts_with("-----BEGIN CERTIFICATE REQUEST-----"));
    }

    #[test]
    fn device_profile_and_region_roundtrip() {
        assert_eq!(ServiceRegion::default(), ServiceRegion::Cn);
        assert_eq!(ServiceRegion::parse_slug("eu"), Some(ServiceRegion::De));
        assert_eq!(DeviceProfile::Pc.device_type(), 4);
        assert_eq!(DeviceProfile::OtherPc.device_type(), 21);
    }
}
