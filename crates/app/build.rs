#[cfg(windows)]
fn main() -> Result<(), String> {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    let mut resource = winresource::WindowsResource::new();
    resource.set_icon("assets/icon.ico");
    resource
        .compile()
        .map_err(|error| format!("failed to compile the Windows icon resource: {error}"))
}

#[cfg(not(windows))]
fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
}
