use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssetKind {
    Symbol,
    Footprint,
    Model3d,
}

impl AssetKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Symbol => "symbol",
            Self::Footprint => "footprint",
            Self::Model3d => "model3d",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PadLayer {
    Top,
    Bottom,
    Multi,
    Other(i32),
}

impl PadLayer {
    pub fn from_pro_code(code: i32) -> Self {
        match code {
            1 => Self::Top,
            2 => Self::Bottom,
            12 => Self::Multi,
            other => Self::Other(other),
        }
    }

    pub fn is_through_hole(self) -> bool {
        matches!(self, Self::Multi | Self::Other(11))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PadShape {
    Rect,
    Round,
    Ellipse,
    Poly,
    Obb,
}

/// Normalized pad geometry in millimetres, with the Y axis pointing down.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PadGeometry {
    pub number: String,
    pub x_mm: f64,
    pub y_mm: f64,
    pub rotation_deg: f64,
    pub width_mm: f64,
    pub height_mm: f64,
    pub shape: PadShape,
    pub layer: PadLayer,
    pub hole_diameter_mm: Option<f64>,
    /// For oval/slot through-hole pads, the secondary drill length in mm.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hole_slot_mm: Option<f64>,
}

impl PadGeometry {
    pub fn is_through_hole(&self) -> bool {
        self.layer.is_through_hole() || self.hole_diameter_mm.is_some()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FootprintGeometry {
    pub name: String,
    pub pads: Vec<PadGeometry>,
}

impl FootprintGeometry {
    pub fn validate(&self) -> Result<(), crate::DomainError> {
        if self.pads.is_empty() {
            return Err(crate::DomainError::InvalidFootprint(format!(
                "{} 没有 PAD",
                self.name
            )));
        }
        let mut numbers = std::collections::HashSet::new();
        for pad in &self.pads {
            if pad.number.trim().is_empty() {
                return Err(crate::DomainError::InvalidFootprint(format!(
                    "{} 含有空焊盘编号",
                    self.name
                )));
            }
            if !pad.x_mm.is_finite()
                || !pad.y_mm.is_finite()
                || !pad.width_mm.is_finite()
                || !pad.height_mm.is_finite()
                || pad.width_mm <= 0.0
                || pad.height_mm <= 0.0
            {
                return Err(crate::DomainError::InvalidFootprint(format!(
                    "{} 的焊盘 {} 尺寸或坐标无效",
                    self.name, pad.number
                )));
            }
            if !numbers.insert(crate::normalize_pad_number(&pad.number)) {
                return Err(crate::DomainError::InvalidFootprint(format!(
                    "{} 的焊盘编号 {} 重复",
                    self.name, pad.number
                )));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SymbolPin {
    pub number: String,
    pub name: String,
    /// EasyEDA Pro pin electrical type (`IN`, `OUT`, `IO`, `PWR`, ...).
    pub electrical_type: String,
    /// Connection endpoint in millimetres, Y down.
    pub x_mm: f64,
    pub y_mm: f64,
    pub rotation_deg: f64,
    pub length_mm: f64,
    /// 1-based symbol unit (Gate A = 1, Gate B = 2, ...). `None` or `Some(1)` for single-unit symbols.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SymbolGeometry {
    pub name: String,
    pub designator: String,
    pub pins: Vec<SymbolPin>,
}

impl SymbolGeometry {
    pub fn validate(&self) -> Result<(), crate::DomainError> {
        if self.pins.is_empty() {
            return Err(crate::DomainError::InvalidSymbol(format!(
                "{} 没有有效编号的 PIN",
                self.name
            )));
        }
        let mut numbers = std::collections::HashSet::new();
        for pin in &self.pins {
            if pin.number.trim().is_empty() {
                return Err(crate::DomainError::InvalidSymbol(format!(
                    "{} 含有未编号引脚",
                    self.name
                )));
            }
            if !numbers.insert(crate::normalize_pad_number(&pin.number)) {
                return Err(crate::DomainError::InvalidSymbol(format!(
                    "{} 的引脚编号 {} 重复",
                    self.name, pin.number
                )));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Model3dRef {
    pub uuid: String,
    pub title: String,
    pub transform: String,
}
