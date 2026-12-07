fn main() {
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        for export in ["DllGetClassObject", "DllCanUnloadNow"] {
            println!("cargo::rustc-cdylib-link-arg=/EXPORT:{export},PRIVATE");
        }
    }
}
