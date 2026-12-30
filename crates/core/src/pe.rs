//! Pure-Rust PE/COFF header and CLR architecture inspector (zero extra dependencies).
//! Used by the auto-updater and module manager to prevent cross-architecture overwrites
//! or mis-loading x64 native binaries inside an ARM64 Windows host (and vice versa).

use anyhow::{Context, Result, bail, ensure};
use std::path::Path;

pub const IMAGE_FILE_MACHINE_I386: u16 = 0x014C;
pub const IMAGE_FILE_MACHINE_AMD64: u16 = 0x8664;
pub const IMAGE_FILE_MACHINE_ARM64: u16 = 0xAA64;

const PE32_MAGIC: u16 = 0x010B;
const PE32_PLUS_MAGIC: u16 = 0x020B;
const COMIMAGE_FLAGS_ILONLY: u32 = 0x0000_0001;
const COMIMAGE_FLAGS_32BITREQUIRED: u32 = 0x0000_0002;
const COMIMAGE_FLAGS_32BITPREFERRED: u32 = 0x0002_0000;
const DATA_DIR_CLR_INDEX: usize = 14;
const MAX_PE_HEADER_READ: usize = 16 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeBinaryArch {
    NativeAmd64,
    NativeArm64,
    /// Pure-IL `.NET` AnyCPU assembly (`ILONLY`, not `32BITREQUIRED`, not `32BITPREFERRED`).
    ClrAnyCpu,
    Other(u16),
}

impl PeBinaryArch {
    pub fn machine_code(self) -> u16 {
        match self {
            Self::NativeAmd64 => IMAGE_FILE_MACHINE_AMD64,
            Self::NativeArm64 => IMAGE_FILE_MACHINE_ARM64,
            Self::ClrAnyCpu => IMAGE_FILE_MACHINE_I386,
            Self::Other(code) => code,
        }
    }
}

pub fn pe_machine_name(arch: PeBinaryArch) -> String {
    match arch {
        PeBinaryArch::NativeAmd64 => format!("AMD64 (0x{IMAGE_FILE_MACHINE_AMD64:04X})"),
        PeBinaryArch::NativeArm64 => format!("ARM64 (0x{IMAGE_FILE_MACHINE_ARM64:04X})"),
        PeBinaryArch::ClrAnyCpu => "CLR AnyCPU (ILONLY)".to_owned(),
        PeBinaryArch::Other(code) => match code {
            IMAGE_FILE_MACHINE_I386 => format!("x86 / 32-bit (0x{code:04X})"),
            _ => format!("Unknown (0x{code:04X})"),
        },
    }
}

/// Returns the expected native PE architecture for the current Windows host binary.
pub fn expected_native_pe_arch() -> Option<PeBinaryArch> {
    if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        Some(PeBinaryArch::NativeAmd64)
    } else if cfg!(all(target_os = "windows", target_arch = "aarch64")) {
        Some(PeBinaryArch::NativeArm64)
    } else {
        None
    }
}

fn read_u16_le(bytes: &[u8], off: usize) -> Result<u16> {
    let slice = bytes
        .get(off..off + 2)
        .context("PE header truncated (u16)")?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32_le(bytes: &[u8], off: usize) -> Result<u32> {
    let slice = bytes
        .get(off..off + 4)
        .context("PE header truncated (u32)")?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn rva_to_file_offset(
    bytes: &[u8],
    sec_table_off: usize,
    num_sections: usize,
    rva: u32,
) -> Option<usize> {
    for idx in 0..num_sections {
        let off = sec_table_off.checked_add(idx.checked_mul(40)?)?;
        if off + 40 > bytes.len() {
            return None;
        }
        let virtual_size = read_u32_le(bytes, off + 8).ok()?;
        let virtual_addr = read_u32_le(bytes, off + 12).ok()?;
        let raw_size = read_u32_le(bytes, off + 16).ok()?;
        let raw_ptr = read_u32_le(bytes, off + 20).ok()?;
        let span = virtual_size.max(raw_size);
        if rva >= virtual_addr && rva < virtual_addr.saturating_add(span) {
            let delta = rva - virtual_addr;
            if delta >= raw_size {
                return None;
            }
            return (raw_ptr as usize).checked_add(delta as usize);
        }
    }
    None
}

fn is_clr_anycpu_pe32(
    bytes: &[u8],
    opt_off: usize,
    opt_size: usize,
    sec_table_off: usize,
    num_sections: usize,
) -> bool {
    let Ok(magic) = read_u16_le(bytes, opt_off) else {
        return false;
    };
    let (data_dir_off, num_rva_off) = match magic {
        PE32_MAGIC => (opt_off + 96, opt_off + 92),
        PE32_PLUS_MAGIC => (opt_off + 112, opt_off + 108),
        _ => return false,
    };
    let Ok(num_rva) = read_u32_le(bytes, num_rva_off) else {
        return false;
    };
    if (num_rva as usize) <= DATA_DIR_CLR_INDEX {
        return false;
    }
    let clr_entry_off = data_dir_off + DATA_DIR_CLR_INDEX * 8;
    if clr_entry_off + 8 > opt_off + opt_size {
        return false;
    }
    let (Ok(clr_rva), Ok(clr_size)) = (
        read_u32_le(bytes, clr_entry_off),
        read_u32_le(bytes, clr_entry_off + 4),
    ) else {
        return false;
    };
    if clr_rva == 0 || clr_size < 20 {
        return false;
    }
    let Some(clr_file_off) = rva_to_file_offset(bytes, sec_table_off, num_sections, clr_rva)
    else {
        return false;
    };
    // IMAGE_COR20_HEADER.Flags is a u32 at offset +16.
    let Ok(flags) = read_u32_le(bytes, clr_file_off + 16) else {
        return false;
    };
    (flags & COMIMAGE_FLAGS_ILONLY) != 0
        && (flags & COMIMAGE_FLAGS_32BITREQUIRED) == 0
        && (flags & COMIMAGE_FLAGS_32BITPREFERRED) == 0
}

/// Parses raw PE/COFF bytes and returns the binary architecture classification.
pub fn inspect_pe_bytes(bytes: &[u8]) -> Result<PeBinaryArch> {
    ensure!(bytes.len() >= 0x40, "PE 文件过小");
    ensure!(&bytes[0..2] == b"MZ", "不是有效的 PE 文件（缺少 MZ 标识）");
    let pe_off = read_u32_le(bytes, 0x3C)? as usize;
    let sig_end = pe_off.checked_add(24).context("PE 偏移溢出")?;
    ensure!(sig_end <= bytes.len(), "PE 文件头被截断");
    ensure!(
        &bytes[pe_off..pe_off + 4] == b"PE\0\0",
        "不是有效的 PE 文件（缺少 PE\\0\\0 签名）"
    );

    let machine = read_u16_le(bytes, pe_off + 4)?;
    let num_sections = read_u16_le(bytes, pe_off + 6)? as usize;
    let opt_size = read_u16_le(bytes, pe_off + 20)? as usize;
    let opt_off = pe_off + 24;
    let sec_table_off = opt_off.checked_add(opt_size).context("PE 节表偏移溢出")?;

    match machine {
        IMAGE_FILE_MACHINE_AMD64 => Ok(PeBinaryArch::NativeAmd64),
        IMAGE_FILE_MACHINE_ARM64 => Ok(PeBinaryArch::NativeArm64),
        IMAGE_FILE_MACHINE_I386 => {
            if opt_size >= 104
                && is_clr_anycpu_pe32(bytes, opt_off, opt_size, sec_table_off, num_sections)
            {
                Ok(PeBinaryArch::ClrAnyCpu)
            } else {
                Ok(PeBinaryArch::Other(IMAGE_FILE_MACHINE_I386))
            }
        }
        other => Ok(PeBinaryArch::Other(other)),
    }
}

/// Reads the PE header (and CLR flags if present) from `path` on disk.
pub fn inspect_pe_file(path: &Path) -> Result<PeBinaryArch> {
    use std::io::Read;
    let file =
        std::fs::File::open(path).with_context(|| format!("打开文件失败: {}", path.display()))?;
    let mut bytes = Vec::new();
    file.take(MAX_PE_HEADER_READ as u64)
        .read_to_end(&mut bytes)
        .with_context(|| format!("读取 PE 文件头失败: {}", path.display()))?;
    inspect_pe_bytes(&bytes)
}

/// Validates that `arch` is compatible with the expected platform tag (`windows-x86_64`,
/// `windows-aarch64`, or `windows-any`) and the current host platform.
pub fn ensure_module_arch_allowed(
    path: &Path,
    manifest_platform: &str,
    host_platform: &str,
) -> Result<PeBinaryArch> {
    let arch = inspect_pe_file(path)
        .with_context(|| format!("校验模块二进制架构失败: {}", path.display()))?;
    let label = pe_machine_name(arch);
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string());

    if manifest_platform == "windows-any" {
        ensure!(
            arch == PeBinaryArch::ClrAnyCpu,
            "模块文件 {file_name} 声明为架构中立 (windows-any)，但实际为 {label}，已拒绝加载"
        );
        return Ok(arch);
    }

    match host_platform {
        "windows-aarch64" => {
            ensure!(
                matches!(arch, PeBinaryArch::NativeArm64 | PeBinaryArch::ClrAnyCpu),
                "模块文件 {file_name} 架构不兼容：当前主程序为 Windows ARM64，检测到 {label}（禁止混装 x64/x86 二进制）"
            );
            Ok(arch)
        }
        "windows-x86_64" => {
            ensure!(
                matches!(arch, PeBinaryArch::NativeAmd64 | PeBinaryArch::ClrAnyCpu),
                "模块文件 {file_name} 架构不兼容：当前主程序为 Windows x64，检测到 {label}（禁止混装 ARM64/x86 二进制）"
            );
            Ok(arch)
        }
        other => bail!("当前平台 {other} 不支持校验 Windows 模块文件 {file_name} ({label})"),
    }
}

#[cfg(test)]
pub(crate) fn synthetic_pe(machine: u16, clr_flags: Option<u32>) -> Vec<u8> {
    let opt_size: u16 = if machine == IMAGE_FILE_MACHINE_I386 {
        224
    } else {
        240
    };
    let pe_off = 0x80usize;
    let opt_off = pe_off + 24;
    let sec_off = opt_off + opt_size as usize;
    let raw_off = 0x200usize;
    let mut buf = vec![0u8; raw_off + 0x100];
    buf[0..2].copy_from_slice(b"MZ");
    buf[0x3C..0x40].copy_from_slice(&(pe_off as u32).to_le_bytes());
    buf[pe_off..pe_off + 4].copy_from_slice(b"PE\0\0");
    buf[pe_off + 4..pe_off + 6].copy_from_slice(&machine.to_le_bytes());
    buf[pe_off + 6..pe_off + 8].copy_from_slice(&1u16.to_le_bytes()); // 1 section
    buf[pe_off + 20..pe_off + 22].copy_from_slice(&opt_size.to_le_bytes());

    let magic = if machine == IMAGE_FILE_MACHINE_I386 {
        PE32_MAGIC
    } else {
        PE32_PLUS_MAGIC
    };
    buf[opt_off..opt_off + 2].copy_from_slice(&magic.to_le_bytes());
    let (num_rva_off, data_dir_off) = if magic == PE32_MAGIC {
        (opt_off + 92, opt_off + 96)
    } else {
        (opt_off + 108, opt_off + 112)
    };
    buf[num_rva_off..num_rva_off + 4].copy_from_slice(&16u32.to_le_bytes());

    // Section ".text": VirtualSize=0x100, VirtualAddress=0x2000, RawSize=0x100, RawPtr=0x200
    buf[sec_off..sec_off + 5].copy_from_slice(b".text");
    buf[sec_off + 8..sec_off + 12].copy_from_slice(&0x100u32.to_le_bytes());
    buf[sec_off + 12..sec_off + 16].copy_from_slice(&0x2000u32.to_le_bytes());
    buf[sec_off + 16..sec_off + 20].copy_from_slice(&0x100u32.to_le_bytes());
    buf[sec_off + 20..sec_off + 24].copy_from_slice(&(raw_off as u32).to_le_bytes());

    if let Some(flags) = clr_flags {
        let clr_dir = data_dir_off + DATA_DIR_CLR_INDEX * 8;
        buf[clr_dir..clr_dir + 4].copy_from_slice(&0x2000u32.to_le_bytes()); // RVA
        buf[clr_dir + 4..clr_dir + 8].copy_from_slice(&72u32.to_le_bytes()); // Size
        buf[raw_off + 16..raw_off + 20].copy_from_slice(&flags.to_le_bytes());
    }
    buf
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_native_amd64_and_arm64() {
        assert_eq!(
            inspect_pe_bytes(&synthetic_pe(IMAGE_FILE_MACHINE_AMD64, None)).unwrap(),
            PeBinaryArch::NativeAmd64
        );
        assert_eq!(
            inspect_pe_bytes(&synthetic_pe(IMAGE_FILE_MACHINE_ARM64, None)).unwrap(),
            PeBinaryArch::NativeArm64
        );
    }

    #[test]
    fn distinguishes_clr_anycpu_from_32bit_required() {
        let anycpu = synthetic_pe(IMAGE_FILE_MACHINE_I386, Some(COMIMAGE_FLAGS_ILONLY));
        assert_eq!(inspect_pe_bytes(&anycpu).unwrap(), PeBinaryArch::ClrAnyCpu);

        let x86_req = synthetic_pe(
            IMAGE_FILE_MACHINE_I386,
            Some(COMIMAGE_FLAGS_ILONLY | COMIMAGE_FLAGS_32BITREQUIRED),
        );
        assert_eq!(
            inspect_pe_bytes(&x86_req).unwrap(),
            PeBinaryArch::Other(IMAGE_FILE_MACHINE_I386)
        );

        let x86_pref = synthetic_pe(
            IMAGE_FILE_MACHINE_I386,
            Some(COMIMAGE_FLAGS_ILONLY | COMIMAGE_FLAGS_32BITPREFERRED),
        );
        assert_eq!(
            inspect_pe_bytes(&x86_pref).unwrap(),
            PeBinaryArch::Other(IMAGE_FILE_MACHINE_I386)
        );

        let native_x86 = synthetic_pe(IMAGE_FILE_MACHINE_I386, None);
        assert_eq!(
            inspect_pe_bytes(&native_x86).unwrap(),
            PeBinaryArch::Other(IMAGE_FILE_MACHINE_I386)
        );
    }

    #[test]
    fn rejects_invalid_or_truncated_pe() {
        assert!(inspect_pe_bytes(b"not a pe").is_err());
        assert!(inspect_pe_bytes(&[0u8; 64]).is_err());
        let mut bad_sig = synthetic_pe(IMAGE_FILE_MACHINE_ARM64, None);
        bad_sig[0x80..0x84].copy_from_slice(b"NOPE");
        assert!(inspect_pe_bytes(&bad_sig).is_err());
    }

    #[test]
    fn enforces_module_arch_rules() {
        let dir = std::env::temp_dir().join(format!("mhc-pe-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let x64 = dir.join("x64.dll");
        let arm64 = dir.join("arm64.dll");
        let anycpu = dir.join("any.exe");
        std::fs::write(&x64, synthetic_pe(IMAGE_FILE_MACHINE_AMD64, None)).unwrap();
        std::fs::write(&arm64, synthetic_pe(IMAGE_FILE_MACHINE_ARM64, None)).unwrap();
        std::fs::write(
            &anycpu,
            synthetic_pe(IMAGE_FILE_MACHINE_I386, Some(COMIMAGE_FLAGS_ILONLY)),
        )
        .unwrap();

        assert!(ensure_module_arch_allowed(&arm64, "windows-aarch64", "windows-aarch64").is_ok());
        assert!(ensure_module_arch_allowed(&anycpu, "windows-aarch64", "windows-aarch64").is_ok());
        assert!(ensure_module_arch_allowed(&x64, "windows-aarch64", "windows-aarch64").is_err());
        assert!(ensure_module_arch_allowed(&anycpu, "windows-any", "windows-aarch64").is_ok());
        assert!(ensure_module_arch_allowed(&x64, "windows-any", "windows-aarch64").is_err());
        assert!(ensure_module_arch_allowed(&arm64, "windows-any", "windows-x86_64").is_err());
        assert!(ensure_module_arch_allowed(&x64, "windows-x86_64", "windows-x86_64").is_ok());
        assert!(ensure_module_arch_allowed(&arm64, "windows-x86_64", "windows-x86_64").is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
