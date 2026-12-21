use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use chrono::Utc;
use lcsc_domain::{normalize_lcsc, safe_file_stem, AssetKind};
use serde::{Deserialize, Serialize};

use crate::emit::{wrap_symbol_library, ConvertedFootprint, ConvertedSymbol, SourceRecord};
use crate::error::ConvertError;

/// Symbol/footprint fields bound into generated KiCad assets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetFields {
    pub lcsc: String,
    pub value: String,
    pub footprint: String,
    pub datasheet: String,
    pub description: String,
    pub mpn: String,
    pub manufacturer: String,
    pub reference_prefix: String,
    #[serde(default)]
    pub datasheet_note: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallOutcome {
    Created,
    Updated,
    Unchanged,
}

impl InstallOutcome {
    pub fn changed(self) -> bool {
        !matches!(self, Self::Unchanged)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetManifest {
    pub lcsc: String,
    pub asset_kind: AssetKind,
    pub asset_name: String,
    pub kicad_reference: String,
    pub source: SourceRecord,
}

/// Project-local library transaction layer.
///
/// Generated files live beneath `root` (normally `<project>/lcsc-picker/`).
/// Writes compare content first, fsync a temporary file, and only replace the
/// active file after copying the old content into `backups/`.
#[derive(Debug, Clone)]
pub struct ProjectAssets {
    root: PathBuf,
}

impl ProjectAssets {
    pub fn new(root: impl AsRef<Path>) -> Self {
        Self {
            root: root.as_ref().to_path_buf(),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn symbol_library_path(&self) -> PathBuf {
        self.root.join("symbols").join("lcsc-picker.kicad_sym")
    }

    pub fn footprint_directory(&self) -> PathBuf {
        self.root.join("footprints").join("lcsc-picker.pretty")
    }

    pub fn footprint_path(&self, footprint_name: &str) -> PathBuf {
        self.footprint_directory()
            .join(format!("{footprint_name}.kicad_mod"))
    }

    pub fn metadata_directory(&self) -> PathBuf {
        self.root.join("metadata")
    }

    pub fn backups_directory(&self) -> PathBuf {
        self.root.join("backups")
    }

    pub fn models_directory(&self) -> PathBuf {
        self.root.join("3dmodels")
    }

    pub fn model_path(&self, lcsc: &str, ext: &str) -> Result<PathBuf, ConvertError> {
        let safe_lcsc = normalize_lcsc(lcsc)
            .map_err(|error| ConvertError::InvalidGeometry(error.to_string()))?;
        let ext_lower = ext.trim().trim_start_matches('.').to_ascii_lowercase();
        if !matches!(ext_lower.as_str(), "step" | "stp" | "wrl") {
            return Err(ConvertError::UnsupportedDocument(format!(
                "不支持的 3D 模型格式：{ext}"
            )));
        }
        Ok(self
            .models_directory()
            .join(format!("LCSC_{safe_lcsc}.{ext_lower}")))
    }

    /// Atomically install a fetched 3D model under `<project>/lcsc-picker/3dmodels/`
    /// and return `(disk_path, kicad_model_uri, outcome)`.
    pub fn install_model_3d(
        &self,
        lcsc: &str,
        ext: &str,
        bytes: &[u8],
    ) -> Result<(PathBuf, String, InstallOutcome), ConvertError> {
        if bytes.is_empty() {
            return Err(ConvertError::InvalidDocument("3D 模型内容为空".to_owned()));
        }
        let safe_lcsc = normalize_lcsc(lcsc)
            .map_err(|error| ConvertError::InvalidGeometry(error.to_string()))?;
        let ext_lower = ext.trim().trim_start_matches('.').to_ascii_lowercase();
        let header = &bytes[..bytes.len().min(256)];
        let header_text = String::from_utf8_lossy(header);
        match ext_lower.as_str() {
            "step" | "stp" => {
                if !header_text.contains("ISO-10303-21") {
                    return Err(ConvertError::InvalidDocument(
                        "STEP 文件头缺少 ISO-10303-21 标识".to_owned(),
                    ));
                }
            }
            "wrl" => {
                if !header_text.trim_start_matches('\u{feff}').trim_start().starts_with("#VRML") {
                    return Err(ConvertError::InvalidDocument(
                        "VRML 文件头缺少 #VRML 标识".to_owned(),
                    ));
                }
            }
            _ => {
                return Err(ConvertError::UnsupportedDocument(format!(
                    "不支持的 3D 模型格式：{ext}"
                )));
            }
        }
        let path = self.model_path(&safe_lcsc, &ext_lower)?;
        let outcome = self.write_if_changed(&path, bytes)?;
        let uri = format!("${{KIPRJMOD}}/lcsc-picker/3dmodels/LCSC_{safe_lcsc}.{ext_lower}");
        Ok((path, uri, outcome))
    }

    pub fn install_footprint(
        &self,
        converted: &ConvertedFootprint,
    ) -> Result<InstallOutcome, ConvertError> {
        let name = validate_asset_name(&converted.name)?;
        let target = self.footprint_path(name);
        let outcome = self.write_if_changed(&target, converted.kicad_source.as_bytes())?;
        let manifest = AssetManifest {
            lcsc: converted.lcsc.clone(),
            asset_kind: AssetKind::Footprint,
            asset_name: converted.name.clone(),
            kicad_reference: format!("lcsc-picker:{}", converted.name),
            source: converted.source.clone(),
        };
        let manifest_outcome = self.write_manifest(&manifest)?;
        Ok(merge_outcomes(outcome, manifest_outcome))
    }

    pub fn install_symbol(
        &self,
        converted: &ConvertedSymbol,
    ) -> Result<InstallOutcome, ConvertError> {
        let name = validate_asset_name(&converted.name)?;
        let fragment_path = self
            .root
            .join("metadata")
            .join("symbol-fragments")
            .join(format!("{name}.kicad_sym"));
        let mut outcome = self.write_if_changed(&fragment_path, converted.fragment.as_bytes())?;
        let library_outcome = self.rebuild_symbol_library()?;
        outcome = merge_outcomes(outcome, library_outcome);
        let manifest = AssetManifest {
            lcsc: converted.lcsc.clone(),
            asset_kind: AssetKind::Symbol,
            asset_name: converted.name.clone(),
            kicad_reference: format!("lcsc-picker:{}", converted.name),
            source: converted.source.clone(),
        };
        let manifest_outcome = self.write_manifest(&manifest)?;
        Ok(merge_outcomes(outcome, manifest_outcome))
    }

    fn rebuild_symbol_library(&self) -> Result<InstallOutcome, ConvertError> {
        let directory = self.root.join("metadata").join("symbol-fragments");
        fs::create_dir_all(&directory)?;
        let mut entries: Vec<PathBuf> = fs::read_dir(&directory)?
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("kicad_sym"))
            .collect();
        entries.sort();
        let mut fragments = Vec::new();
        for path in entries {
            let text = fs::read_to_string(&path)?;
            fragments.push(text);
        }
        let library = wrap_symbol_library(&fragments);
        self.write_if_changed(&self.symbol_library_path(), library.as_bytes())
    }

    fn write_manifest(&self, manifest: &AssetManifest) -> Result<InstallOutcome, ConvertError> {
        let safe_lcsc = normalize_lcsc(&manifest.lcsc)
            .map_err(|error| ConvertError::InvalidGeometry(error.to_string()))?;
        let filename = format!("{}.{}.json", safe_lcsc, manifest.asset_kind.as_str());
        let path = self.metadata_directory().join(filename);
        // Re-fetching the same document must not make an otherwise identical
        // install look updated solely because the conversion clock advanced.
        let mut manifest = manifest.clone();
        if let Ok(existing_raw) = fs::read_to_string(&path) {
            if let Ok(existing) = serde_json::from_str::<AssetManifest>(&existing_raw) {
                let same_source = existing.lcsc == manifest.lcsc
                    && existing.asset_kind == manifest.asset_kind
                    && existing.asset_name == manifest.asset_name
                    && existing.kicad_reference == manifest.kicad_reference
                    && existing.source.lcsc == manifest.source.lcsc
                    && existing.source.asset_kind == manifest.source.asset_kind
                    && existing.source.source == manifest.source.source
                    && existing.source.source_uuid == manifest.source.source_uuid
                    && existing.source.source_title == manifest.source.source_title
                    && existing.source.source_updated_at == manifest.source.source_updated_at
                    && existing.source.generator_version == manifest.source.generator_version
                    && existing.source.attribution == manifest.source.attribution;
                if same_source {
                    manifest.source.fetched_at = existing.source.fetched_at;
                }
            }
        }
        let json = serde_json::to_string_pretty(&manifest)
            .map_err(|error| ConvertError::Json(error.to_string()))?;
        self.write_if_changed(&path, format!("{json}\n").as_bytes())
    }

    fn write_if_changed(
        &self,
        target: &Path,
        content: &[u8],
    ) -> Result<InstallOutcome, ConvertError> {
        let existed = target.is_file();
        if existed {
            if let Ok(existing) = fs::read(target) {
                if existing == content {
                    return Ok(InstallOutcome::Unchanged);
                }
            }
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        if existed {
            let relative = target.strip_prefix(&self.root).unwrap_or(target);
            let stamp = Utc::now().format("%Y%m%dT%H%M%S%.9fZ");
            let backup = self
                .backups_directory()
                .join(stamp.to_string())
                .join(relative);
            if let Some(parent) = backup.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::copy(target, &backup).map_err(|source| ConvertError::IoPath {
                path: backup.display().to_string(),
                source,
            })?;
            OpenOptions::new()
                .write(true)
                .open(&backup)
                .and_then(|file| file.sync_all())
                .map_err(|source| ConvertError::IoPath {
                    path: backup.display().to_string(),
                    source,
                })?;
        }
        let mut temporary_name = target.as_os_str().to_os_string();
        temporary_name.push(".tmp");
        let temporary = PathBuf::from(temporary_name);
        {
            let mut file = File::create(&temporary).map_err(|source| ConvertError::IoPath {
                path: temporary.display().to_string(),
                source,
            })?;
            file.write_all(content)
                .and_then(|_| file.sync_all())
                .map_err(|source| ConvertError::IoPath {
                    path: temporary.display().to_string(),
                    source,
                })?;
        }
        if existed {
            fs::remove_file(target).map_err(|source| ConvertError::IoPath {
                path: target.display().to_string(),
                source,
            })?;
        }
        if let Err(error) = fs::rename(&temporary, target) {
            let _ = fs::remove_file(&temporary);
            return Err(ConvertError::IoPath {
                path: target.display().to_string(),
                source: error,
            });
        }
        Ok(if existed {
            InstallOutcome::Updated
        } else {
            InstallOutcome::Created
        })
    }
}

fn validate_asset_name(name: &str) -> Result<&str, ConvertError> {
    if name.is_empty() || name.len() > 80 || safe_file_stem(name, 80) != name {
        return Err(ConvertError::InvalidGeometry(format!(
            "资产名不是安全的文件名词：{name:?}"
        )));
    }
    Ok(name)
}

fn merge_outcomes(first: InstallOutcome, second: InstallOutcome) -> InstallOutcome {
    use InstallOutcome::*;
    match (first, second) {
        (Unchanged, Unchanged) => Unchanged,
        (Updated, _) | (_, Updated) => Updated,
        (Created, _) | (_, Created) => Created,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::emit::{build_footprint, build_symbol};
    use chrono::{DateTime, Utc};
    use lcsc_domain::EasyEdaDocument;
    use serde_json::Value;

    fn doc(name: &str) -> EasyEdaDocument {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/easyeda")
            .join(name);
        let value: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        EasyEdaDocument {
            uuid: value
                .pointer("/result/uuid")
                .unwrap()
                .as_str()
                .unwrap()
                .into(),
            title: value
                .pointer("/result/title")
                .unwrap()
                .as_str()
                .unwrap()
                .into(),
            display_title: value
                .pointer("/result/display_title")
                .unwrap()
                .as_str()
                .unwrap()
                .into(),
            doc_type: value.pointer("/result/docType").unwrap().as_i64().unwrap() as i32,
            data_str: value
                .pointer("/result/dataStr")
                .unwrap()
                .as_str()
                .unwrap()
                .into(),
            model_3d_uri: None,
            updated_at: value
                .pointer("/result/updated_at")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
        }
    }

    fn fields(value: &str) -> AssetFields {
        AssetFields {
            lcsc: "C25804".into(),
            value: value.into(),
            footprint: "lcsc-picker:LCSC_C25804".into(),
            datasheet: "https://example.invalid/ds.pdf".into(),
            description: "Resistor".into(),
            mpn: "0603WAF1002T5E".into(),
            manufacturer: "UNI-ROYAL(Uniroyal Elec)".into(),
            reference_prefix: "R".into(),
            datasheet_note: String::new(),
        }
    }

    #[test]
    fn install_is_idempotent_and_versions_updates() {
        let dir = tempfile::tempdir().unwrap();
        let assets = ProjectAssets::new(dir.path().join("lcsc-picker"));
        let now = DateTime::parse_from_rfc3339("2026-12-18T14:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let fp = build_footprint(&doc("fp-R0603.json"), &fields("10kΩ"), now).unwrap();
        let sym = build_symbol(&doc("sym-R0603.json"), &fields("10kΩ"), now).unwrap();
        assert_eq!(
            assets.install_footprint(&fp).unwrap(),
            InstallOutcome::Created
        );
        assert_eq!(
            assets.install_symbol(&sym).unwrap(),
            InstallOutcome::Created
        );
        assert_eq!(
            assets.install_footprint(&fp).unwrap(),
            InstallOutcome::Unchanged
        );
        assert_eq!(
            assets.install_symbol(&sym).unwrap(),
            InstallOutcome::Unchanged
        );
        assert!(assets.footprint_path("LCSC_C25804").is_file());
        let library = fs::read_to_string(assets.symbol_library_path()).unwrap();
        assert!(library.contains("(symbol \"LCSC_C25804\""));
        assert!(library.contains("\"LCSC\" \"C25804\""));
        let manifest =
            fs::read_to_string(assets.metadata_directory().join("C25804.footprint.json")).unwrap();
        assert!(manifest.contains("b44c1b381d26462586b8a8d9fac22ec8"));
        assert!(manifest.contains("EasyEDA Pro"));

        let updated_fields = fields("10kΩ ±1%");
        let fp2 = build_footprint(&doc("fp-R0603.json"), &updated_fields, now).unwrap();
        let sym2 = build_symbol(&doc("sym-R0603.json"), &updated_fields, now).unwrap();
        assert_eq!(
            assets.install_footprint(&fp2).unwrap(),
            InstallOutcome::Updated
        );
        assert_eq!(
            assets.install_symbol(&sym2).unwrap(),
            InstallOutcome::Updated
        );
        let backups = fs::read_dir(assets.backups_directory()).unwrap().count();
        assert!(backups >= 1);
        let updated_lib = fs::read_to_string(assets.symbol_library_path()).unwrap();
        assert!(updated_lib.contains("10kΩ ±1%"));
        // Only one symbol despite two versions.
        assert_eq!(updated_lib.matches("(symbol \"LCSC_C25804\"").count(), 1);
    }

    #[test]
    fn rejects_unsafe_asset_name() {
        let dir = tempfile::tempdir().unwrap();
        let assets = ProjectAssets::new(dir.path());
        let mut fp = ConvertedFootprint {
            name: "../escape".into(),
            lcsc: "C1".into(),
            kicad_source: String::new(),
            geometry: lcsc_domain::FootprintGeometry {
                name: "x".into(),
                pads: vec![],
            },
            source: SourceRecord {
                lcsc: "C1".into(),
                asset_kind: AssetKind::Footprint,
                source: "EasyEDA Pro".into(),
                source_uuid: "u".into(),
                source_title: "x".into(),
                source_updated_at: None,
                fetched_at: Utc::now(),
                generator_version: "0.1.0".into(),
                attribution: "x".into(),
            },
        };
        assert!(matches!(
            assets.install_footprint(&fp).unwrap_err(),
            ConvertError::InvalidGeometry(_)
        ));
        fp.name = "LCSC_C1".into();
        fp.lcsc = "../../outside".into();
        assert!(matches!(
            assets.install_footprint(&fp).unwrap_err(),
            ConvertError::InvalidGeometry(_)
        ));
    }

    #[test]
    fn installs_valid_3d_model_idempotently_and_rejects_bad_headers() {
        let dir = tempfile::tempdir().unwrap();
        let assets = ProjectAssets::new(dir.path().join("lcsc-picker"));
        let step = b"ISO-10303-21;\nHEADER;\nENDSEC;\nDATA;\nENDSEC;\nEND-ISO-10303-21;\n";

        let (path, uri, first) = assets.install_model_3d("C25804", "step", step).unwrap();
        assert_eq!(first, InstallOutcome::Created);
        assert!(path.is_file());
        assert_eq!(uri, "${KIPRJMOD}/lcsc-picker/3dmodels/LCSC_C25804.step");

        let (_, _, second) = assets.install_model_3d("C25804", "STEP", step).unwrap();
        assert_eq!(second, InstallOutcome::Unchanged);

        assert!(assets.install_model_3d("C25804", "step", b"not a step").is_err());
        assert!(assets.install_model_3d("C25804", "exe", step).is_err());
        assert!(assets.install_model_3d("C25804", "wrl", b"not vrml").is_err());
    }
}
