# Rebuilding the Ply harness

The median development rebuild of the `ply` binary was **5.90 seconds**. This measures a full rebuild of the harness with its dependencies already compiled, not a first install, a release build or the desktop UI.

On [this revision](https://github.com/theolundqvist/ply/commit/cbd4589), with Rust 1.100.1, Ubuntu 26.04, an AMD Ryzen 9 7950X3D and four Cargo jobs:

```sh
export CARGO_BUILD_JOBS=4
cargo build --locked --bin ply
for run in 1 2 3 4 5; do
  cargo clean -p ply
  time cargo build --locked --bin ply
done
```

Elapsed seconds from invoking Cargo until the binary was ready: 5.64, 6.19, 5.92, 5.90, 5.81.
