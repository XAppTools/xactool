// Adapted for xactool from rules_applecross ba79ad844cd1911e77a94601a31b891289156121 (Apache-2.0). See THIRD-PARTY.txt.
fn main() {
    let files = [
        "lzfse_encode.c",
        "lzfse_encode_base.c",
        "lzfse_encode_stream.c",
        "lzfse_fse.c",
        "lzvn_encode_base.c",
    ];
    let mut build = cc::Build::new();
    println!("cargo:rerun-if-changed=vendor/lzfse");
    for file in files {
        build.file(format!("vendor/lzfse/{file}"));
        println!("cargo:rerun-if-changed=vendor/lzfse/{file}");
    }
    build
        .include("vendor/lzfse")
        .opt_level(2)
        .warnings(false)
        .compile("lzfse");
}
