//! Compiles the C code in `vendor/playfair`.

fn main() {
    let files = [
        "hand_garble.c",
        "modified_md5.c",
        "omg_hax.c",
        "playfair.c",
        "sap_hash.c",
    ];
    println!("cargo:rerun-if-changed=vendor/playfair");
    cc::Build::new()
        .files(files.map(|file| format!("vendor/playfair/{file}")))
        .warnings(false) // Not our code, and kept unmodified.
        // It counts on integers that wrap around. MSVC does that, others need to be told.
        .flag_if_supported("-fwrapv")
        .compile("playfair");
}
