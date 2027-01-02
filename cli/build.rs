//! The app's version is in package.json, and `peetmail-cli --version` says it too.

fn main() {
    println!("cargo:rerun-if-changed=../package.json");
    let package = std::fs::read_to_string("../package.json").expect("package.json");
    let version = package.lines().find_map(|l| l.trim().strip_prefix("\"version\": \"")?.split('"').next()).expect("a version in package.json");
    println!("cargo:rustc-env=PEETMAIL_VERSION={version}");
}
