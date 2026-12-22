// A separate signed entry point, not a mutable setting or a CLI option
// forwarded from the remote host. Both workspaces share the same UI.
#[cfg(target_os = "macos")]
fn main() {
    ply_ui::run_local();
}
#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("The This Mac workspace requires macOS.");
    std::process::exit(1);
}
