//! Local device identity and published Networking services (pure-Rust ECDSA).
use super::{ConnectOptions, MEDIUM_LAN, MEDIUM_LAN1, MEDIUM_P2P, random_key};
use crate::common::epoch_ms;
use crate::protocol::messages::device::{
    DeviceCredential, NetworkDevice, PhysicalDevice, device_group, device_service,
};
use crate::protocol::messages::lyra::PhysicalFrame;
use crate::{Result, identity::Account, proximity::WifiCapabilities};
use der::Encode;
use ecdsa::signature::Signer;
use p256::ecdsa::DerSignature;

pub(super) fn physical_device(
    account: &Account,
    name: &str,
    device_type: u32,
    supported_medium: u64,
    wifi: Option<&WifiCapabilities>,
) -> PhysicalDevice {
    let supported_medium = supported_medium | if wifi.is_some() { MEDIUM_P2P } else { 0 };
    PhysicalDevice {
        short_id: Some(account.short_id().into_bytes()),
        version: Some(1),
        account_id: Some(account.account_id().as_bytes()[..4].to_vec()),
        device_type: Some(device_type as u64),
        name: Some(name.into()),
        supported_medium: Some(supported_medium),
        wifi_proto: wifi.copied().map(WifiCapabilities::physical_proto),
    }
}

pub(super) fn physical_sync(
    account: &Account,
    name: &str,
    device_type: u32,
    medium: u64,
    wifi: Option<&WifiCapabilities>,
) -> PhysicalFrame {
    PhysicalFrame::sync_request(
        epoch_ms(),
        physical_device(account, name, device_type, MEDIUM_LAN | medium, wifi),
        medium,
    )
}

pub(super) fn physical_sync_reply(
    account: &Account,
    name: &str,
    device_type: u32,
    medium: u64,
    wifi: Option<&WifiCapabilities>,
) -> PhysicalFrame {
    PhysicalFrame::sync_reply(
        epoch_ms(),
        physical_device(account, name, device_type, MEDIUM_LAN | medium, wifi),
        medium,
    )
}

pub(super) fn network_device(
    account: &Account,
    o: &ConnectOptions,
    local_ip: std::net::Ipv4Addr,
) -> Result<NetworkDevice> {
    let nonce = random_key();
    let sig: DerSignature = account.pkey.sign(&nonce);
    let group = device_group(DeviceCredential {
        nonce: Some(nonce),
        certificate: Some(account.cert3.to_der()?),
        signature: Some(sig.to_bytes().to_vec()),
    });
    let mut services = vec![device_service(
        "com.xiaomi.mirror",
        "cast",
        o.capabilities.encode().to_vec(),
    )];
    if o.publish_mishare {
        services.push(device_service(
            "com.miui.mishare.connectivity",
            "miLyraShare",
            Vec::new(),
        ));
        // Keep the inbound pcmanager service handlers. Only its advertisements
        // change: HyperOS can still use pcmanager:miLyraShareTransfer over LAN.
        if !o.lan_only_receiver {
            services.push(device_service("pcmanager", "miLyraShare", Vec::new()));
            services.push(device_service(
                "pcmanager",
                "miLyraShareTransfer",
                Vec::new(),
            ));
            services.push(device_service("pcmanager", "miShareBasic", Vec::new()));
        }
    }
    if o.publish_notifications {
        services.push(device_service(
            "com.milink.service",
            "NotificationTrans",
            Vec::new(),
        ));
    }
    services.push(device_service("pcmanager", "universalClipboard", vec![1]));
    services.push(device_service(
        "com.milink.service",
        "publicMetadataVersion",
        vec![0, 0],
    ));
    services.push(device_service(
        "com.milink.service",
        "miHandoff",
        Vec::new(),
    ));
    Ok(NetworkDevice {
        name: Some(o.device_name.clone()),
        device_type: Some(account.device_type as u64),
        full_id: Some(account.full_id().into_bytes()),
        account_id: Some(account.account_id().into_bytes()),
        service_version: None,
        services,
        group: Some(group),
        region: o.build_region.clone(),
        market_name: Some(
            o.market_name
                .as_deref()
                .unwrap_or(&o.device_name)
                .to_owned(),
        ),
        supported_medium: Some(
            MEDIUM_LAN
                | MEDIUM_LAN1
                | if o.wifi_capabilities.is_some() {
                    MEDIUM_P2P
                } else {
                    0
                },
        ),
        short_id: Some(account.short_id()),
        lan_port: None,
        lan_ip: (!local_ip.is_unspecified()).then(|| local_ip.to_string().into_bytes()),
        wifi_ssid: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Account, LinkKind};

    #[test]
    fn lan_receiver_checks_identity_and_disallows_direct_options() {
        let mut opts = ConnectOptions::lan_receiver("Receiver");
        let other = Account::OTHER_PC_DEVICE_TYPE;
        assert!(opts.validate_link(other, LinkKind::Lan).is_ok());
        assert!(
            opts.validate_link(Account::PC_DEVICE_TYPE, LinkKind::Lan)
                .is_err()
        );
        assert!(opts.validate_link(other, LinkKind::Direct).is_err());
        opts.prefer_p2p_upgrade = true;
        assert!(opts.validate_link(other, LinkKind::Lan).is_err());
        opts.prefer_p2p_upgrade = false;
        opts.wifi_capabilities = Some(WifiCapabilities::gc_capable());
        assert!(opts.validate_link(other, LinkKind::Lan).is_err());
        opts.wifi_capabilities = None;
        opts.p2p_device_address = Some("test".into());
        assert!(opts.validate_link(other, LinkKind::Lan).is_err());
    }

    #[test]
    fn lan_receiver_advertisement_and_stock_pc_are_distinct() {
        let temp = std::env::temp_dir().join(format!("lan-advert-{}", uuid::Uuid::new_v4()));
        let (other, normal) =
            crate::mishare::tests::make_same_account_pc_pair(&temp, Account::OTHER_PC_DEVICE_TYPE);
        let opts = ConnectOptions::lan_receiver("Receiver");
        let sync = physical_device(
            &other,
            &opts.device_name,
            other.device_type,
            MEDIUM_LAN,
            opts.wifi_capabilities.as_ref(),
        );
        assert_eq!(sync.device_type, Some(21));
        assert_eq!(sync.supported_medium, Some(MEDIUM_LAN));
        assert!(sync.wifi_proto.is_none());
        let ip = std::net::Ipv4Addr::LOCALHOST;
        let net = network_device(&other, &opts, ip).unwrap();
        assert_eq!(net.device_type, Some(21));
        assert_eq!(net.supported_medium, Some(MEDIUM_LAN | MEDIUM_LAN1));
        assert!(net.services.iter().any(|s| s.app.as_deref()
            == Some("com.miui.mishare.connectivity")
            && s.name.as_deref() == Some("miLyraShare")
            && s.status == Some(1)));
        let pc_share = |d: &NetworkDevice| {
            d.services
                .iter()
                .filter(|s| {
                    s.app.as_deref() == Some("pcmanager")
                        && s.name.as_deref().is_some_and(|n| n.contains("Share"))
                })
                .count()
        };
        assert_eq!(pc_share(&net), 0);
        assert!(
            net.services
                .iter()
                .any(|s| s.app.as_deref() == Some("pcmanager")
                    && s.name.as_deref() == Some("universalClipboard"))
        );
        let stock = ConnectOptions {
            wifi_capabilities: Some(WifiCapabilities::gc_capable()),
            ..Default::default()
        };
        let net = network_device(&normal, &stock, ip).unwrap();
        assert_eq!(net.device_type, Some(4));
        assert_eq!(pc_share(&net), 3);
        assert_eq!(net.supported_medium.unwrap() & MEDIUM_P2P, MEDIUM_P2P);
        std::fs::remove_dir_all(temp).unwrap();
    }
}
