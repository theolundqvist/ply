// Pre-rename macOS updaters copy this Cargo artifact out of a persistent
// target directory. Keep producing it so they never repackage a stale UI.
fn main() {
    ply_ui::run();
}
