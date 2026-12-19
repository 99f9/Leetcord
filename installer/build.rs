use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn find_rc_exe() -> Option<PathBuf> {
    if let Ok(status) = Command::new("rc.exe").arg("/?").output() {
        if status.status.success() || !status.stdout.is_empty() || !status.stderr.is_empty() {
            return Some(PathBuf::from("rc.exe"));
        }
    }
    let kits_bin = Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(entries) = fs::read_dir(kits_bin) {
        for entry in entries.flatten() {
            let p = entry.path().join("x64").join("rc.exe");
            if p.is_file() {
                candidates.push(p);
            }
        }
    }
    candidates.sort();
    candidates.pop()
}

fn parse_ver_quad(ver: &str) -> (u16, u16, u16, u16) {
    let mut parts = ver
        .split('.')
        .map(|s| s.parse::<u16>().unwrap_or(0));
    (
        parts.next().unwrap_or(1),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
    )
}

fn main() {
    println!("cargo:rerun-if-changed=app.manifest");
    println!("cargo:rerun-if-changed=leetcord.ico");
    println!("cargo:rerun-if-changed=src/ui.html");
    println!("cargo:rerun-if-changed=Cargo.toml");

    let manifest = Path::new("app.manifest")
        .canonicalize()
        .expect("app.manifest missing");
    println!("cargo:rustc-link-arg=/MANIFEST:EMBED");
    println!(
        "cargo:rustc-link-arg=/MANIFESTINPUT:{}",
        manifest.display()
    );

    // Standard Windows binary security mitigations (benign PE header hygiene)
    println!("cargo:rustc-link-arg=/NXCOMPAT");
    println!("cargo:rustc-link-arg=/DYNAMICBASE");
    println!("cargo:rustc-link-arg=/HIGHENTROPYVA");
    println!("cargo:rustc-link-arg=/CETCOMPAT");
    println!("cargo:rustc-link-arg=/DEPENDENTLOADFLAG:0x800");

    // Compile Windows VS_VERSION_INFO + application icon resource via rc.exe
    let pkg_ver = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "1.0.3".to_string());
    let (maj, min, pat, bld) = parse_ver_quad(&pkg_ver);
    let ver_str = format!("{maj}.{min}.{pat}.{bld}");
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR missing"));

    let icon_line = Path::new("leetcord.ico")
        .canonicalize()
        .ok()
        .map(|p| {
            let s = p.display().to_string();
            let clean = s.strip_prefix(r"\\?\").unwrap_or(&s).replace('\\', "\\\\");
            format!("1 ICON \"{clean}\"\r\n")
        })
        .unwrap_or_default();

    let rc_content = format!(
        "{icon_line}\
1 VERSIONINFO\r\n\
FILEVERSION {maj},{min},{pat},{bld}\r\n\
PRODUCTVERSION {maj},{min},{pat},{bld}\r\n\
FILEOS 0x40004\r\n\
FILETYPE 0x1\r\n\
BEGIN\r\n\
    BLOCK \"StringFileInfo\"\r\n\
    BEGIN\r\n\
        BLOCK \"040904B0\"\r\n\
        BEGIN\r\n\
            VALUE \"CompanyName\", \"99f9\\0\"\r\n\
            VALUE \"FileDescription\", \"Leetcord Setup\\0\"\r\n\
            VALUE \"FileVersion\", \"{ver_str}\\0\"\r\n\
            VALUE \"InternalName\", \"LeetcordSetup.exe\\0\"\r\n\
            VALUE \"LegalCopyright\", \"Copyright (c) 2026 99f9 (MIT)\\0\"\r\n\
            VALUE \"OriginalFilename\", \"LeetcordSetup.exe\\0\"\r\n\
            VALUE \"ProductName\", \"Leetcord\\0\"\r\n\
            VALUE \"ProductVersion\", \"{ver_str}\\0\"\r\n\
        END\r\n\
    END\r\n\
    BLOCK \"VarFileInfo\"\r\n\
    BEGIN\r\n\
        VALUE \"Translation\", 0x0409, 1200\r\n\
    END\r\n\
END\r\n"
    );

    let rc_path = out_dir.join("LeetcordSetup.rc");
    let res_path = out_dir.join("LeetcordSetup.res");
    fs::write(&rc_path, rc_content).expect("write LeetcordSetup.rc");

    if let Some(rc_exe) = find_rc_exe() {
        let status = Command::new(&rc_exe)
            .args([
                "/nologo",
                "/fo",
                res_path.to_str().expect("res path utf8"),
                rc_path.to_str().expect("rc path utf8"),
            ])
            .status()
            .expect("failed running rc.exe");
        assert!(status.success(), "rc.exe failed compiling LeetcordSetup.rc");
        println!("cargo:rustc-link-arg={}", res_path.display());
    } else {
        println!("cargo:warning=rc.exe not found; skipping VERSIONINFO and icon resource");
    }
}
