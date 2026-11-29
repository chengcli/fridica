pub mod actor;
mod commit;
pub mod configuration;
pub mod controls;
pub mod dispatcher;
pub(crate) mod group;
pub mod manager;

use fridica_core::delegation;
mod effects;
pub mod external;
mod linked;
mod overleaf;
mod posts;
mod progress;
mod quota;
pub mod refusal;
use fridica_core::failure;
mod replies;
mod results;

pub(crate) mod projects;
pub mod runtime;
pub mod service;
pub mod verdict;
