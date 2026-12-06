//! On the iOS simulator the Keychain wants an application identifier and a
//! keychain group, and an ad hoc signature may not carry them. As Xcode does
//! for a simulator build, they are linked into the executable's
//! `__TEXT,__entitlements` section instead, and the bundler signs ad hoc
//! without entitlements. A device build gets its entitlements from the
//! signature the owner's team makes, so nothing happens for it here.

use std::env;
use std::path::PathBuf;

const BUNDLE_ID: &str = "app.localgpt.spike.phone-check";

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if env::var("TARGET").as_deref() != Ok("aarch64-apple-ios-sim") {
        return;
    }
    let id = format!("SIMULATOR.{BUNDLE_ID}");
    let plist = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>application-identifier</key><string>{id}</string>
	<key>keychain-access-groups</key><array><string>{id}</string></array>
</dict>
</plist>
"#
    );
    let out = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let path = out.join("simulator.entitlements");
    std::fs::write(&path, plist).expect("the entitlements file");
    println!(
        "cargo:rustc-link-arg-bin=phone-check=-Wl,-sectcreate,__TEXT,__entitlements,{}",
        path.display()
    );
}
