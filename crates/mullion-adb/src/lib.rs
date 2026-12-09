//! F388:手机通道的过滤器。吃「节点 → 本机 adb server」方向的字节,按写死的规则表
//! 决定转发、拒绝还是询问。**护栏,不是安全边界**(ADR-014 后果 4)。

pub mod devices;
mod frame;
mod gate;
mod request;
mod rules;
mod words;

pub use devices::{body_of, host_request, parse_devices, DeviceStatus};
pub use gate::{Action, Gate, Verdict};
pub use rules::{Class, Rule, RULES};
