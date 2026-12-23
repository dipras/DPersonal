//! No tray icon on Linux (it would need a GTK / appindicator dependency).

use std::sync::Arc;

use crate::instance::Signal;
use crate::shared::Shared;

pub fn start(_: Arc<Shared>, _: Arc<dyn Fn(Signal) + Send + Sync>) {}
pub fn stop() {}
pub fn refresh() {}
