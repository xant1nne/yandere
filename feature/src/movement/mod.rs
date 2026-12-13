// Movement module. The second-payload ports (air budget, strafe direction,
// movement fix) live directly in `impls` so the engine stays in one place.
mod bhop;
pub mod telemetry;
pub(crate) use impls::AirBudget;
pub mod impls;
mod jumpbug;

pub use bhop::set_pre_original_grounded;
pub use impls::*;

pub mod autopeek;
pub mod forecast;
pub mod pixelsurf;
pub mod recorder;
