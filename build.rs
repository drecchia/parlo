//! Compiles translations and embeds the icon and version information in
//! Windows executables.

/// Parlo (fork): compiles `assets/translation/i18n/*.po` into
/// `$OUT_DIR/translation/`, apart from the app's catalogs.
fn translation_catalogs() {
    let source = std::path::Path::new("assets/translation/i18n");
    println!("cargo:rerun-if-changed={}", source.display());
    let output = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("set by Cargo"))
        .join("translation");
    std::fs::create_dir_all(&output).expect("the catalogs' folder can be made");
    fastframe_i18n::build::compile_directory(source, &output)
        .unwrap_or_else(|error| panic!("{error}"));
}

fn main() {
    fastframe_i18n::build::compile_catalogs("assets/i18n");
    // Parlo (fork): call transcription's own catalogs, read through the same
    // gettext (`src/call_transcription/i18n.rs`).
    call_transcription_catalogs();

    // Parlo (fork): the version shown is upstream's, plus `+<PARLO_BUILD>`
    // when the build names one (the Windows build passes the release commit),
    // so Cargo.toml and Cargo.lock keep upstream's version.
    println!("cargo:rerun-if-env-changed=PARLO_BUILD");
    // Parlo (fork): the tone guard's own catalogs (`src/tone_guard/i18n.rs`),
    // compiled into `$OUT_DIR/tone_guard/` apart from the app's.
    {
        let source = std::path::Path::new("assets/tone-guard/i18n");
        println!("cargo:rerun-if-changed={}", source.display());
        let output = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("set by Cargo"))
            .join("tone_guard");
        std::fs::create_dir_all(&output).expect("the catalogs' folder can be made");
        fastframe_i18n::build::compile_directory(source, &output)
            .unwrap_or_else(|error| panic!("{error}"));
    }
    let mut version = std::env::var("CARGO_PKG_VERSION").unwrap_or_default();
    if let Ok(build) = std::env::var("PARLO_BUILD") {
        let build = build.trim();
        if !build.is_empty() && build.chars().all(|c| c.is_ascii_alphanumeric() || c == '.') {
            version = format!("{version}+{build}");
        }
    }
    println!("cargo:rustc-env=PARLO_VERSION={version}");

    // Parlo (fork): translation's own catalogs (`src/translation/i18n.rs`).
    translation_catalogs();

    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rerun-if-changed=packaging/parlo/parlo.ico");
        let mut resource = winresource::WindowsResource::new();
        // `brand::NAME`, which a build script cannot import.
        resource
            .set_icon("packaging/parlo/parlo.ico")
            .set("ProductName", "Parlo")
            .set("FileDescription", "Parlo")
            .set("ProductVersion", &version);
        if let Err(error) = resource.compile() {
            println!("cargo:warning=Windows resources not embedded: {error}");
        }
    }

    // Parlo (fork): external tools' own catalogs (`src/external_tools/i18n.rs`),
    // compiled into `$OUT_DIR/external_tools/` apart from the app's.
    {
        let source = std::path::Path::new("assets/external-tools/i18n");
        println!("cargo:rerun-if-changed={}", source.display());
        let output = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("set by Cargo"))
            .join("external_tools");
        std::fs::create_dir_all(&output).expect("the catalogs' folder can be made");
        fastframe_i18n::build::compile_directory(source, &output)
            .unwrap_or_else(|error| panic!("{error}"));
    }

    // Parlo (fork): the providers' own catalogs (`src/llm_providers/i18n.rs`),
    // compiled into `$OUT_DIR/llm_providers/` apart from the app's.
    {
        let source = std::path::Path::new("assets/llm-providers/i18n");
        println!("cargo:rerun-if-changed={}", source.display());
        let output = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("set by Cargo"))
            .join("llm_providers");
        std::fs::create_dir_all(&output).expect("the catalogs' folder can be made");
        fastframe_i18n::build::compile_directory(source, &output)
            .unwrap_or_else(|error| panic!("{error}"));
    }

    // Parlo (fork): remote transcription's own catalogs
    // (`src/transcribe/i18n.rs`), compiled apart from the app's.
    {
        let source = std::path::Path::new("assets/remote-transcription/i18n");
        println!("cargo:rerun-if-changed={}", source.display());
        let output = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("set by Cargo"))
            .join("remote_transcription");
        std::fs::create_dir_all(&output).expect("the catalogs' folder can be made");
        fastframe_i18n::build::compile_directory(source, &output)
            .unwrap_or_else(|error| panic!("{error}"));
    }
}

/// Parlo (fork): compiles `assets/call-transcription/i18n/*.po` into
/// `$OUT_DIR/call_transcription/`, apart from the app's catalogs.
fn call_transcription_catalogs() {
    let source = std::path::Path::new("assets/call-transcription/i18n");
    println!("cargo:rerun-if-changed={}", source.display());
    let output = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("set by Cargo"))
        .join("call_transcription");
    std::fs::create_dir_all(&output).expect("the catalogs' folder can be made");
    fastframe_i18n::build::compile_directory(source, &output)
        .unwrap_or_else(|error| panic!("{error}"));
}
