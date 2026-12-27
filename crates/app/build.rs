//! Puts the icon, the version details and the manifest into the program.

fn main() {
    println!("cargo::rerun-if-changed=assets");
    // "N" editions of Windows lack Media Foundation. Loading it only when it is needed
    // lets the program start there and explain what to install.
    println!("cargo::rustc-link-arg-bins=/DELAYLOAD:mfplat.dll");
    println!("cargo::rustc-link-arg-bins=delayimp.lib");
    winresource::WindowsResource::new()
        // Becomes icon number 1, which the `ui` crate loads for the window.
        .set_icon("assets/dimenshare.ico")
        .set_manifest_file("assets/dimenshare.manifest")
        // What Task Manager and the firewall show.
        .set("FileDescription", "Dimenshare")
        .set("ProductName", "Dimenshare")
        .set("LegalCopyright", "GPL-3.0-only")
        .compile()
        .expect("the resource compiler from the Windows SDK should run");
}
