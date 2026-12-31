//! Whether a check may do what could do harm on a real desktop.

#[cfg(windows)]
pub fn in_a_virtual_machine() -> bool {
    let maker = std::process::Command::new("reg")
        .args(["query", r"HKLM\HARDWARE\DESCRIPTION\System\BIOS", "/v"])
        .arg("SystemManufacturer")
        .output();
    maker.is_ok_and(|maker| String::from_utf8_lossy(&maker.stdout).contains("QEMU"))
}

#[cfg(target_os = "macos")]
pub fn in_a_virtual_machine() -> bool {
    let told = std::process::Command::new("sysctl")
        .args(["-n", "kern.hv_vmm_present"])
        .output();
    told.is_ok_and(|told| told.stdout.trim_ascii() == b"1")
}

#[cfg(target_os = "linux")]
pub fn in_a_virtual_machine() -> bool {
    std::process::Command::new("systemd-detect-virt")
        .args(["--vm", "--quiet"])
        .status()
        .is_ok_and(|status| status.success())
}
