pub mod hub;
use std::{fs::File, io::Read, sync::LazyLock};

pub type Result<T, E = Box<dyn std::error::Error + Send + Sync>> = std::result::Result<T, E>;

pub fn id() -> String {
    static RANDOM: LazyLock<File> = LazyLock::new(|| File::open("/dev/urandom").unwrap());
    let mut bytes = [0; 16];
    (&*RANDOM).read_exact(&mut bytes).unwrap();
    format!("{:032x}", u128::from_be_bytes(bytes))
}
