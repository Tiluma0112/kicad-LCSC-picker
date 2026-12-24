//! EasyEDA Pro document parsing, conversion to KiCad files, and atomic
//! project-level library installation.

pub mod easyeda;
pub mod emit;
pub mod error;
pub mod install;

pub use easyeda::{
    parse_footprint_document, parse_symbol_document, ConductiveGraphic, EmbeddedModel3d,
    FootprintDocument, FpArc, FpCircle, GraphicSegment, SymbolArc, SymbolCircle, SymbolDocument,
    SymbolPolyline,
};
pub use emit::{
    build_footprint, build_symbol, emit_footprint, emit_footprint_with_model,
    emit_symbol_fragment, wrap_symbol_library, ConvertedFootprint, ConvertedSymbol, SourceRecord,
};
pub use error::ConvertError;
pub use install::{AssetFields, InstallOutcome, ProjectAssets};
