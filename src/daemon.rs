pub mod client;
pub mod import;
pub mod init;
pub mod protocol;
pub mod server;

pub use client::Client;
pub use protocol::{DEFAULT_SOCKET_PATH, PROTOCOL_VERSION, Request, TargetRequest};
pub use server::{AuthPolicy, Server, ServerConfig};

pub const SOCKET_ACCESS_HINT: &str = "请确认执行账号属于 dotm 组且 dotm.socket 已启用";
