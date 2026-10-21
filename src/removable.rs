//! Drives and «Безпечне вилучення» — the tray's Safely Remove Hardware is Explorer's.
//!
//! A drive letter → its disk (`IOCTL_STORAGE_GET_DEVICE_NUMBER`, matched among the
//! present `GUID_DEVINTERFACE_DISK` interfaces) → the disk's device node → its parent (the
//! USB device), asked to eject with `CM_Request_Device_EjectW`, as the tray applet does.
//! A program holding a file open vetoes it; the veto names the program.

use std::path::PathBuf;

use windows::core::PCWSTR;
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_Get_Parent, CM_Request_Device_EjectW, SetupDiDestroyDeviceInfoList,
    SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW, SetupDiGetDeviceInterfaceDetailW,
    CR_SUCCESS, DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, PNP_VETO_TYPE, SP_DEVICE_INTERFACE_DATA,
    SP_DEVICE_INTERFACE_DETAIL_DATA_W, SP_DEVINFO_DATA,
};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Storage::FileSystem::{
    BusTypeUsb, CreateFileW, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW,
    FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Ioctl::{
    PropertyStandardQuery, StorageDeviceProperty, GUID_DEVINTERFACE_DISK,
    IOCTL_STORAGE_GET_DEVICE_NUMBER, IOCTL_STORAGE_QUERY_PROPERTY, STORAGE_DEVICE_DESCRIPTOR,
    STORAGE_DEVICE_NUMBER, STORAGE_PROPERTY_QUERY,
};

use crate::loc;
use crate::logutil;

/// `GetDriveTypeW` values.
const DRIVE_REMOVABLE: u32 = 2;
const DRIVE_FIXED: u32 = 3;
const DRIVE_CDROM: u32 = 5;

#[derive(Clone, Debug)]
pub struct Drive {
    pub root: PathBuf,
    /// «Мітка (E:)», as Explorer names a drive.
    pub name: String,
    /// USB stick / card reader / USB disk — offers «Вилучити».
    pub ejectable: bool,
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

/// Explorer's drive caption: the label, or the kind of drive, then the letter.
fn drive_name(label: &str, letter: char, kind: u32) -> String {
    let label = if label.is_empty() {
        match kind {
            DRIVE_REMOVABLE => loc::t("Знімний диск", "Removable disk"),
            DRIVE_CDROM => loc::t("Дисковод", "Optical drive"),
            _ => loc::t("Локальний диск", "Local disk"),
        }
        .to_string()
    } else {
        label.to_string()
    };
    format!("{label} ({letter}:)")
}

fn open_volume(letter: char) -> Option<HANDLE> {
    let path = wide(&format!("\\\\.\\{letter}:"));
    // Access 0: device IOCTLs only, no read rights (and no admin) needed.
    unsafe {
        CreateFileW(
            PCWSTR(path.as_ptr()),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        )
    }
    .ok()
}

fn device_number(handle: HANDLE) -> Option<STORAGE_DEVICE_NUMBER> {
    let mut number = STORAGE_DEVICE_NUMBER::default();
    let mut got = 0u32;
    unsafe {
        DeviceIoControl(
            handle,
            IOCTL_STORAGE_GET_DEVICE_NUMBER,
            None,
            0,
            Some((&mut number as *mut STORAGE_DEVICE_NUMBER).cast()),
            std::mem::size_of::<STORAGE_DEVICE_NUMBER>() as u32,
            Some(&mut got),
            None,
        )
    }
    .ok()?;
    Some(number)
}

fn on_usb(handle: HANDLE) -> bool {
    let query = STORAGE_PROPERTY_QUERY {
        PropertyId: StorageDeviceProperty,
        QueryType: PropertyStandardQuery,
        ..Default::default()
    };
    let mut buf = [0u8; 1024];
    let mut got = 0u32;
    let ok = unsafe {
        DeviceIoControl(
            handle,
            IOCTL_STORAGE_QUERY_PROPERTY,
            Some((&query as *const STORAGE_PROPERTY_QUERY).cast()),
            std::mem::size_of::<STORAGE_PROPERTY_QUERY>() as u32,
            Some(buf.as_mut_ptr().cast()),
            buf.len() as u32,
            Some(&mut got),
            None,
        )
    }
    .is_ok();
    if !ok || (got as usize) < std::mem::size_of::<STORAGE_DEVICE_DESCRIPTOR>() {
        return false;
    }
    let desc = unsafe { (buf.as_ptr() as *const STORAGE_DEVICE_DESCRIPTOR).read_unaligned() };
    desc.BusType == BusTypeUsb
}

/// Every drive letter, removable ones flagged.
pub fn drives() -> Vec<Drive> {
    let mask = unsafe { GetLogicalDrives() };
    let mut out = Vec::new();
    for i in 0..26u32 {
        if mask & (1 << i) == 0 {
            continue;
        }
        let letter = (b'A' + i as u8) as char;
        let root = format!("{letter}:\\");
        let root_w = wide(&root);
        let kind = unsafe { GetDriveTypeW(PCWSTR(root_w.as_ptr())) };
        if !matches!(kind, DRIVE_REMOVABLE | DRIVE_FIXED | DRIVE_CDROM) {
            continue;
        }
        let mut label = [0u16; 128];
        let _ = unsafe {
            GetVolumeInformationW(PCWSTR(root_w.as_ptr()), Some(&mut label), None, None, None, None)
        };
        let end = label.iter().position(|&c| c == 0).unwrap_or(label.len());
        let label = String::from_utf16_lossy(&label[..end]);
        let ejectable = kind == DRIVE_REMOVABLE
            || (kind == DRIVE_FIXED
                && open_volume(letter).is_some_and(|h| {
                    let usb = on_usb(h);
                    unsafe {
                        let _ = CloseHandle(h);
                    }
                    usb
                }));
        out.push(Drive {
            root: PathBuf::from(&root),
            name: drive_name(&label, letter, kind),
            ejectable,
        });
    }
    out
}

/// The device node of the disk numbered `number`.
fn disk_devinst(number: &STORAGE_DEVICE_NUMBER) -> Option<u32> {
    unsafe {
        let set = SetupDiGetClassDevsW(
            Some(&GUID_DEVINTERFACE_DISK),
            PCWSTR::null(),
            None,
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        )
        .ok()?;
        let mut found = None;
        for index in 0.. {
            let mut iface = SP_DEVICE_INTERFACE_DATA {
                cbSize: std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
                ..Default::default()
            };
            if SetupDiEnumDeviceInterfaces(set, None, &GUID_DEVINTERFACE_DISK, index, &mut iface)
                .is_err()
            {
                break;
            }
            let mut need = 0u32;
            let _ = SetupDiGetDeviceInterfaceDetailW(set, &iface, None, 0, Some(&mut need), None);
            if need == 0 {
                continue;
            }
            // u64 storage: the detail struct wants 8-byte alignment.
            let mut storage = vec![0u64; (need as usize).div_ceil(8)];
            let detail = storage.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
            (*detail).cbSize = std::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
            let mut info = SP_DEVINFO_DATA {
                cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32,
                ..Default::default()
            };
            if SetupDiGetDeviceInterfaceDetailW(set, &iface, Some(detail), need, None, Some(&mut info))
                .is_err()
            {
                continue;
            }
            let path = PCWSTR((*detail).DevicePath.as_ptr());
            let Ok(handle) = CreateFileW(
                path,
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES(0),
                None,
            ) else {
                continue;
            };
            let same = device_number(handle).is_some_and(|n| {
                n.DeviceType == number.DeviceType && n.DeviceNumber == number.DeviceNumber
            });
            let _ = CloseHandle(handle);
            if same {
                found = Some(info.DevInst);
                break;
            }
        }
        let _ = SetupDiDestroyDeviceInfoList(set);
        found
    }
}

/// Ask the drive's device to eject. `Err` = why not (a veto names the program).
/// Blocks while Windows asks the programs — never on the UI thread.
pub fn eject(root: &std::path::Path) -> Result<(), String> {
    let letter = root
        .to_string_lossy()
        .chars()
        .next()
        .filter(char::is_ascii_alphabetic)
        .ok_or_else(|| "no drive letter".to_string())?;
    let handle = open_volume(letter).ok_or_else(|| format!("{letter}: cannot be opened"))?;
    let number = device_number(handle);
    unsafe {
        let _ = CloseHandle(handle);
    }
    let number = number.ok_or_else(|| format!("{letter}: no device number"))?;
    let disk = disk_devinst(&number).ok_or_else(|| format!("{letter}: disk not found"))?;
    let mut parent = 0u32;
    let has_parent = unsafe { CM_Get_Parent(&mut parent, disk, 0) } == CR_SUCCESS;
    // The USB device first (that is what is removed), the disk itself if it will not go.
    let mut last = String::new();
    for devinst in has_parent.then_some(parent).into_iter().chain(Some(disk)) {
        let mut veto = PNP_VETO_TYPE::default();
        let mut veto_name = [0u16; 260];
        let result =
            unsafe { CM_Request_Device_EjectW(devinst, Some(&mut veto), Some(&mut veto_name), 0) };
        if result == CR_SUCCESS && veto.0 == 0 {
            logutil::info(&format!("removable: {letter}: ejected"));
            return Ok(());
        }
        let end = veto_name.iter().position(|&c| c == 0).unwrap_or(0);
        let who = String::from_utf16_lossy(&veto_name[..end]);
        last = if who.is_empty() {
            format!("CONFIGRET {} veto {}", result.0, veto.0)
        } else {
            who
        };
        logutil::info(&format!(
            "removable: {letter}: eject {devinst:#x} refused ({last})"
        ));
    }
    Err(last)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drive_names_follow_explorer() {
        assert_eq!(drive_name("KINGSTON", 'E', DRIVE_REMOVABLE), "KINGSTON (E:)");
        assert!(drive_name("", 'C', DRIVE_FIXED).ends_with("(C:)"));
        assert_ne!(
            drive_name("", 'F', DRIVE_REMOVABLE),
            drive_name("", 'F', DRIVE_FIXED)
        );
    }

    #[test]
    fn system_drive_is_listed_and_not_ejectable() {
        let all = drives();
        let c = all
            .iter()
            .find(|d| d.root.to_string_lossy().eq_ignore_ascii_case("C:\\"))
            .expect("C: listed");
        assert!(!c.ejectable);
    }
}
