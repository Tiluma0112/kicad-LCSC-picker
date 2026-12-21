mod app;
mod category_zh;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use clap::Parser;
use eframe::egui;

const NOTO_SANS_CJK_SC: &[u8] = include_bytes!("../assets/fonts/NotoSansCJKsc-Regular.otf");

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub(crate) enum RendererChoice {
    /// OpenGL through eframe/glow (default fallback for all desktop targets).
    Glow,
    /// wgpu (DX12 on Windows, Metal on macOS, Vulkan/GL on Linux).
    Wgpu,
}

#[derive(Debug, Parser)]
#[command(name = "lcsc-picker-ui", version = env!("CARGO_PKG_VERSION"))]
struct Args {
    /// User data directory containing catalog.db.
    #[arg(long)]
    data_dir: Option<PathBuf>,
    /// Explicit catalog SQLite path (overrides <data-dir>/catalog.db).
    #[arg(long)]
    catalog: Option<PathBuf>,
    /// Open the picker on this catalog first-level category (English upstream key).
    #[arg(long)]
    category: Option<String>,
    /// Initial global search keyword.
    #[arg(long)]
    keyword: Option<String>,
    /// Disable network access entirely: the catalog is already local, and
    /// this also turns off the live hover image preview.
    #[arg(long)]
    offline: bool,
    /// Graphics backend. The default `wgpu` prefers Vulkan (NVIDIA/AMD/Intel
    /// on Windows/Linux), then Metal/DX12/GL; use `glow` to force legacy OpenGL.
    #[arg(long, value_enum, default_value_t = RendererChoice::Wgpu)]
    renderer: RendererChoice,
}

fn trace_renderer(message: &str) {
    let Ok(path) = std::env::var("LCSC_PICKER_UI_TRACE") else {
        return;
    };
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0);
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        use std::io::Write as _;
        let _ = writeln!(file, "{millis} {message}");
    }
}

/// Prefer a Vulkan adapter (native cross-platform path on Windows/Linux).
/// wgpu's backend set still includes Metal, DX12 and GL so the same binary
/// can present on other platforms or fall back when Vulkan is unavailable.
fn wgpu_configuration() -> eframe::egui_wgpu::WgpuConfiguration {
    use eframe::egui_wgpu::{WgpuSetup, WgpuSetupCreateNew};
    use eframe::wgpu;

    let mut setup = WgpuSetupCreateNew::default();
    setup.instance_descriptor.backends =
        wgpu::Backends::VULKAN | wgpu::Backends::METAL | wgpu::Backends::DX12 | wgpu::Backends::GL;
    setup.native_adapter_selector = Some(Arc::new(
        |adapters: &[wgpu::Adapter], surface: Option<&wgpu::Surface<'_>>| {
            let mut candidates: Vec<&wgpu::Adapter> = adapters
                .iter()
                .filter(|adapter| {
                    surface.is_none_or(|surface| adapter.is_surface_supported(surface))
                })
                .collect();
            if candidates.is_empty() {
                candidates = adapters.iter().collect();
            }
            candidates.sort_by_key(|adapter| {
                let info = adapter.get_info();
                let backend = match info.backend {
                    wgpu::Backend::Vulkan => 0,
                    wgpu::Backend::Metal => 1,
                    wgpu::Backend::Dx12 => 2,
                    wgpu::Backend::Gl => 3,
                    _ => 4,
                };
                let device = match info.device_type {
                    wgpu::DeviceType::DiscreteGpu => 0,
                    wgpu::DeviceType::IntegratedGpu => 1,
                    wgpu::DeviceType::VirtualGpu => 2,
                    wgpu::DeviceType::Cpu => 3,
                    wgpu::DeviceType::Other => 4,
                };
                (backend, device)
            });
            let Some(selected) = candidates.first().copied() else {
                return Err("没有找到可用于窗口呈现的图形适配器".to_owned());
            };
            let info = selected.get_info();
            trace_renderer(&format!(
                "wgpu selected backend={:?} device_type={:?} name={} driver={} {}",
                info.backend, info.device_type, info.name, info.driver, info.driver_info
            ));
            Ok(selected.clone())
        },
    ));
    eframe::egui_wgpu::WgpuConfiguration {
        wgpu_setup: WgpuSetup::CreateNew(setup),
        ..Default::default()
    }
}

fn install_noto_sans_cjk(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "noto_sans_cjk_sc".to_owned(),
        Arc::new(egui::FontData::from_static(NOTO_SANS_CJK_SC)),
    );
    // Bundled Noto Sans CJK SC is the primary face on every platform, so the
    // Chinese UI does not depend on fonts installed in the host OS.
    fonts
        .families
        .entry(egui::FontFamily::Proportional)
        .or_default()
        .insert(0, "noto_sans_cjk_sc".to_owned());
    fonts
        .families
        .entry(egui::FontFamily::Monospace)
        .or_default()
        .push("noto_sans_cjk_sc".to_owned());
    ctx.set_fonts(fonts);
}

fn main() -> eframe::Result<()> {
    let args = Args::parse();
    let renderer = match args.renderer {
        RendererChoice::Glow => eframe::Renderer::Glow,
        RendererChoice::Wgpu => eframe::Renderer::Wgpu,
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1280.0, 780.0])
            .with_min_inner_size([1024.0, 720.0])
            .with_title("LCSC Picker · 器件选择器"),
        vsync: true,
        renderer,
        wgpu_options: if renderer == eframe::Renderer::Wgpu {
            wgpu_configuration()
        } else {
            Default::default()
        },
        ..Default::default()
    };
    eframe::run_native(
        "LCSC Picker · 器件选择器",
        options,
        Box::new(move |cc| {
            install_noto_sans_cjk(&cc.egui_ctx);
            Ok(Box::new(app::PickerApp::new(cc, args)))
        }),
    )
}
