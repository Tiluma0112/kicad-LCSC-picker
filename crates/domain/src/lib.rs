//! Shared product vocabulary for the LCSC picker.
//!
//! This crate deliberately contains no I/O.  Search rows, live API records,
//! normalized EasyEDA geometry, and explainable match results all meet here.

pub mod asset;
pub mod error;
pub mod matching;
pub mod model;
pub mod normalize;
pub mod package;

pub use asset::*;
pub use error::*;
pub use matching::*;
pub use model::*;
pub use normalize::*;
pub use package::*;

/// Product identity used in metadata and diagnostics.
pub const PRODUCT_ID: &str = "com.lcscpicker.app";
pub const PRODUCT_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const CONFIG_SCHEMA_VERSION: u32 = 1;
