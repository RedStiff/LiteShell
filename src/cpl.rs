//! Control Panel hub: launch canonical `control.exe /name Microsoft.*` items.

#[derive(Clone, Copy, Debug)]
pub struct CplItem {
    pub canonical: &'static str,
    pub title: &'static str,
    pub category: &'static str,
}

pub const ITEMS: &[CplItem] = &[
    CplItem { canonical: "Microsoft.PowerOptions", title: "Power Options", category: "Hardware" },
    CplItem { canonical: "Microsoft.DevicesAndPrinters", title: "Devices and Printers", category: "Hardware" },
    CplItem { canonical: "Microsoft.DeviceManager", title: "Device Manager", category: "Hardware" },
    CplItem { canonical: "Microsoft.Sound", title: "Sound", category: "Hardware" },
    CplItem { canonical: "Microsoft.Keyboard", title: "Keyboard", category: "Hardware" },
    CplItem { canonical: "Microsoft.Mouse", title: "Mouse", category: "Hardware" },
    CplItem { canonical: "Microsoft.Display", title: "Display", category: "Appearance" },
    CplItem { canonical: "Microsoft.Personalization", title: "Personalization", category: "Appearance" },
    CplItem { canonical: "Microsoft.Fonts", title: "Fonts", category: "Appearance" },
    CplItem { canonical: "Microsoft.ColorManagement", title: "Color Management", category: "Appearance" },
    CplItem { canonical: "Microsoft.NotificationAreaIcons", title: "Notification Area Icons", category: "Appearance" },
    CplItem { canonical: "Microsoft.Taskbar", title: "Taskbar and Navigation", category: "Appearance" },
    CplItem { canonical: "Microsoft.NetworkAndSharingCenter", title: "Network and Sharing Center", category: "Network" },
    CplItem { canonical: "Microsoft.InternetOptions", title: "Internet Options", category: "Network" },
    CplItem { canonical: "Microsoft.WindowsFirewall", title: "Windows Firewall", category: "Network" },
    CplItem { canonical: "Microsoft.SyncCenter", title: "Sync Center", category: "Network" },
    CplItem { canonical: "Microsoft.WorkFolders", title: "Work Folders", category: "Network" },
    CplItem { canonical: "Microsoft.DateAndTime", title: "Date and Time", category: "Clock" },
    CplItem { canonical: "Microsoft.RegionAndLanguage", title: "Region", category: "Clock" },
    CplItem { canonical: "Microsoft.UserAccounts", title: "User Accounts", category: "Accounts" },
    CplItem { canonical: "Microsoft.CredentialManager", title: "Credential Manager", category: "Accounts" },
    CplItem { canonical: "Microsoft.ProgramsAndFeatures", title: "Programs and Features", category: "Programs" },
    CplItem { canonical: "Microsoft.DefaultPrograms", title: "Default Programs", category: "Programs" },
    CplItem { canonical: "Microsoft.AutoPlay", title: "AutoPlay", category: "Programs" },
    CplItem { canonical: "Microsoft.FolderOptions", title: "File Explorer Options", category: "Programs" },
    CplItem { canonical: "Microsoft.IndexingOptions", title: "Indexing Options", category: "Programs" },
    CplItem { canonical: "Microsoft.System", title: "System", category: "System" },
    CplItem { canonical: "Microsoft.AdministrativeTools", title: "Administrative Tools", category: "System" },
    CplItem { canonical: "Microsoft.BitLockerDriveEncryption", title: "BitLocker", category: "System" },
    CplItem { canonical: "Microsoft.BackupAndRestore", title: "Backup and Restore", category: "System" },
    CplItem { canonical: "Microsoft.Recovery", title: "Recovery", category: "System" },
    CplItem { canonical: "Microsoft.Troubleshooting", title: "Troubleshooting", category: "System" },
    CplItem { canonical: "Microsoft.StorageSpaces", title: "Storage Spaces", category: "System" },
    CplItem { canonical: "Microsoft.EaseOfAccessCenter", title: "Ease of Access", category: "Ease of Access" },
    CplItem { canonical: "Microsoft.SpeechRecognition", title: "Speech Recognition", category: "Ease of Access" },
    CplItem { canonical: "Microsoft.WindowsUpdate", title: "Windows Update", category: "Update" },
    CplItem { canonical: "Microsoft.WindowsDefender", title: "Windows Security", category: "Security" },
    CplItem { canonical: "Microsoft.ActionCenter", title: "Security and Maintenance", category: "Security" },
];

pub fn categories() -> Vec<&'static str> {
    let mut names: Vec<&str> = ITEMS.iter().map(|i| i.category).collect();
    names.sort_unstable();
    names.dedup();
    names
}

pub fn launch(canonical: &str) {
    crate::taskbar::open_control(canonical);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn has_power_options() {
        assert!(ITEMS.iter().any(|i| i.canonical == "Microsoft.PowerOptions"));
    }

    #[test]
    fn categories_nonempty() {
        assert!(!categories().is_empty());
    }
}
