//! Access rights of `C:\ProgramData\WindhawkRust`.
//!
//! The service runs programs from this folder as SYSTEM and injects its DLLs into other processes,
//! so only SYSTEM and Administrators may change them. Injected engines and the island run as the
//! normal user and need write access to [`WRITABLE_DIRS`] and `Engine\engine.log`, nothing else.

use crate::windhawk_store::STANDALONE_REGISTRY_ROOT;
use core::ffi::c_void;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use winreg::enums::HKEY_LOCAL_MACHINE;
use winreg::RegKey;

const WRITABLE_DIRS: [&str; 3] = [r"Engine\SymbolCache", r"Engine\ModsWritable", "Extensions"];
const WRITABLE_FILE: &str = r"Engine\engine.log";
/// Increase to apply changed rules to existing installs.
const RULES_VERSION: u32 = 1;

const FILE_READ_ATTRIBUTES: u32 = 0x80;
const READ_CONTROL: u32 = 0x0002_0000;
const WRITE_DAC: u32 = 0x0004_0000;
const WRITE_OWNER: u32 = 0x0008_0000;
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
const OWNER_SECURITY_INFORMATION: u32 = 0x1;
const DACL_SECURITY_INFORMATION: u32 = 0x4;

#[link(name = "advapi32")]
extern "system" {
    fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
        sddl: *const u16,
        revision: u32,
        descriptor: *mut *mut c_void,
        size: *mut u32,
    ) -> i32;
    fn SetKernelObjectSecurity(handle: *mut c_void, info: u32, descriptor: *const c_void) -> i32;
}

#[link(name = "kernel32")]
extern "system" {
    fn LocalFree(mem: *mut c_void) -> *mut c_void;
}

/// Entries for SYSTEM, Administrators, Users and both kinds of AppContainer packages.
fn base_entries(flags: &str) -> String {
    [
        ("FA", "SY"),
        ("FA", "BA"),
        ("0x1200a9", "BU"),
        ("0x1200a9", "AC"),
        ("0x1200a9", "S-1-15-2-2"),
    ]
    .map(|(rights, who)| format!("(A;{flags};{rights};;;{who})"))
    .concat()
}

fn set_security(file: &File, owner: Option<&str>, dacl: &str) -> io::Result<()> {
    let owner_part = owner.map(|o| format!("O:{o}")).unwrap_or_default();
    let sddl: Vec<u16> = format!("{owner_part}D:{dacl}\0").encode_utf16().collect();
    let mut info = DACL_SECURITY_INFORMATION;
    if owner.is_some() {
        info |= OWNER_SECURITY_INFORMATION;
    }
    unsafe {
        let mut descriptor = std::ptr::null_mut();
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            1,
            &mut descriptor,
            std::ptr::null_mut(),
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let ok = SetKernelObjectSecurity(file.as_raw_handle().cast(), info, descriptor);
        let error = io::Error::last_os_error();
        LocalFree(descriptor);
        if ok == 0 {
            return Err(error);
        }
    }
    Ok(())
}

/// Replace the owner and access list of everything below `base`. The owner matters because it can
/// always change the access list. Links are never followed, or a planted one could redirect this to
/// other folders; the parent is locked before its children for the same reason.
/// Continues after an error and returns the first one.
fn apply_rules(base: &Path, owner: Option<&str>) -> io::Result<()> {
    let writable_dirs = WRITABLE_DIRS.map(|d| base.join(d));
    let writable_file = base.join(WRITABLE_FILE);
    let mut access = FILE_READ_ATTRIBUTES | READ_CONTROL | WRITE_DAC;
    if owner.is_some() {
        access |= WRITE_OWNER;
    }

    let mut result = Ok(());
    let mut pending = vec![base.to_path_buf()];
    while let Some(path) = pending.pop() {
        let step: io::Result<()> = (|| {
            let file = OpenOptions::new()
                .access_mode(access)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(&path)?;
            let attributes = file.metadata()?.file_attributes();
            let is_dir = attributes & FILE_ATTRIBUTE_DIRECTORY != 0;
            let is_link = attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0;
            let is_writable_dir = writable_dirs.contains(&path);
            let dacl = if path == base {
                format!("PAI{}", base_entries("OICI"))
            } else if is_writable_dir {
                format!("AI(A;OICI;0x1301bf;;;BU){}", base_entries("OICIID"))
            } else if path == writable_file {
                format!("AI(A;;0x12019f;;;BU){}", base_entries("ID"))
            } else if is_dir {
                format!("AI{}", base_entries("OICIID"))
            } else {
                format!("AI{}", base_entries("ID"))
            };
            set_security(&file, owner, &dacl)?;
            if is_dir && !is_link && !is_writable_dir {
                for entry in std::fs::read_dir(&path)? {
                    pending.push(entry?.path());
                }
            }
            Ok(())
        })();
        if let Err(e) = step {
            if result.is_ok() {
                result = Err(io::Error::new(e.kind(), format!("{}: {e}", path.display())));
            }
        }
    }
    result
}

fn create_writable_locations(base: &Path) -> io::Result<()> {
    for dir in WRITABLE_DIRS {
        std::fs::create_dir_all(base.join(dir))?;
    }
    // Users cannot create files in `Engine`, so the log has to exist.
    OpenOptions::new().create(true).append(true).open(base.join(WRITABLE_FILE))?;
    Ok(())
}

/// Restrict the install folder, new or existing. Needs administrator rights. Walks the folder only
/// once per rules version; the registry remembers it together with the folder's creation time, so a
/// deleted and recreated folder is restricted again.
pub fn secure_install_dir(base: &Path) -> io::Result<()> {
    create_writable_locations(base)?;
    let (key, _) = RegKey::predef(HKEY_LOCAL_MACHINE)
        .create_subkey(format!(r"{STANDALONE_REGISTRY_ROOT}\Settings"))?;
    let applied = format!("{RULES_VERSION}:{}", std::fs::metadata(base)?.creation_time());
    if key.get_value::<String, _>("InstallAclApplied").ok().as_ref() == Some(&applied) {
        return Ok(());
    }
    apply_rules(base, Some("BA"))?;
    key.set_value("InstallAclApplied", &applied)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn icacls(args: &[&str]) -> String {
        let out = Command::new("icacls.exe").args(args).output().unwrap();
        assert!(out.status.success(), "icacls {args:?}");
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    #[test]
    fn users_can_write_only_where_needed() {
        let root = std::env::temp_dir().join(format!("wh_acl_test_{}", std::process::id()));
        let (base, outside) = (root.join("base"), root.join("outside"));
        let engine = base.join("Engine");
        std::fs::create_dir_all(engine.join("64")).unwrap();
        std::fs::create_dir_all(base.join("ModsSource")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("keep.txt"), "x").unwrap();
        let dll = engine.join("64").join("windhawk.dll");
        let daemon = base.join("windhawk-rust-daemon.exe");
        std::fs::write(&dll, "dll").unwrap();
        std::fs::write(&daemon, "exe").unwrap();
        // What earlier versions did, plus an explicit grant on a file and a planted link.
        icacls(&[engine.to_str().unwrap(), "/grant", "*S-1-5-32-545:(OI)(CI)M"]);
        icacls(&[daemon.to_str().unwrap(), "/grant", "*S-1-1-0:F"]);
        let link = base.join("ModsSource").join("link");
        let linked = Command::new("cmd.exe")
            .args(["/c", "mklink", "/J"])
            .args([&link, &outside])
            .output()
            .unwrap();
        assert!(linked.status.success());

        create_writable_locations(&base).unwrap();
        let outside_before = icacls(&[outside.join("keep.txt").to_str().unwrap()]);
        // Without elevation the owner cannot be changed; the access list is what is tested here.
        apply_rules(&base, None).unwrap();

        for path in [&dll, &daemon] {
            let acl = icacls(&[path.to_str().unwrap()]);
            assert!(!acl.contains("Everyone") && !acl.contains("(M)"), "{acl}");
            // Users and both AppContainer groups can still read and execute.
            assert_eq!(acl.matches("(I)(RX)").count(), 3, "{acl}");
        }
        assert_eq!(icacls(&[outside.join("keep.txt").to_str().unwrap()]), outside_before);

        let append = |p: &Path| OpenOptions::new().append(true).open(p);
        // Administrators may write everywhere, so this part only means something for normal users.
        let elevated = Command::new("net.exe")
            .arg("session")
            .output()
            .is_ok_and(|o| o.status.success());
        if !elevated {
            assert!(append(&dll).is_err());
            assert!(append(&daemon).is_err());
            assert!(std::fs::rename(&daemon, base.join("moved.exe")).is_err());
            assert!(std::fs::remove_file(&dll).is_err());
            for dir in [&base, &engine, &engine.join("64"), &base.join("ModsSource")] {
                assert!(std::fs::write(dir.join("planted.dll"), "x").is_err(), "{dir:?}");
            }
        }
        assert_eq!(std::fs::read_to_string(&dll).unwrap(), "dll");
        append(&base.join(WRITABLE_FILE)).unwrap();
        for dir in WRITABLE_DIRS {
            let sub = base.join(dir).join("sub");
            std::fs::create_dir_all(&sub).unwrap();
            std::fs::write(sub.join("tmp"), "x").unwrap();
            std::fs::rename(sub.join("tmp"), sub.join("done")).unwrap();
            std::fs::remove_file(sub.join("done")).unwrap();
        }

        // Remove the link first so the cleanup cannot reach `outside` through it.
        icacls(&[base.to_str().unwrap(), "/reset"]);
        icacls(&[base.join("ModsSource").to_str().unwrap(), "/reset"]);
        icacls(&[link.to_str().unwrap(), "/reset", "/L"]);
        std::fs::remove_dir(&link).unwrap();
        icacls(&[base.to_str().unwrap(), "/reset", "/T"]);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
