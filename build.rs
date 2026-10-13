fn main() {
    // Application icon for liteshell.exe (Explorer, Alt+Tab, task manager).
    let _ = embed_resource::compile("assets/liteshell.rc", embed_resource::NONE);
    println!("cargo:rerun-if-changed=assets/liteshell.ico");
    println!("cargo:rerun-if-changed=assets/liteshell.rc");
}
