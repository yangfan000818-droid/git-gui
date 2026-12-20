use objc2::MainThreadMarker;
use objc2_app_kit::{
    NSUserInterfaceItemIdentification, NSView, NSVisualEffectBlendingMode, NSVisualEffectMaterial,
    NSVisualEffectState, NSVisualEffectView, NSWindowOrderingMode,
};
use objc2_foundation::{ns_string, NSPoint, NSRect, NSSize};
use serde::Deserialize;

#[derive(Deserialize)]
pub(crate) struct GlassRegion {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    radius: f64,
}

// WebKit 的 backdrop-filter 只模糊网页内容。把系统材质放在 WebView 下方，
// 只在弹层覆盖的区域模糊窗口外的桌面，关闭时移除对应的视图。
#[tauri::command]
pub(crate) fn set_glass_regions(
    window: tauri::WebviewWindow,
    regions: Vec<GlassRegion>,
) -> Result<(), String> {
    let mtm = MainThreadMarker::new().ok_or("窗口效果需要在主线程设置")?;
    let ptr = window.ns_view().map_err(|e| e.to_string())?;
    // SAFETY: Tauri 返回当前窗口持有的 NSView，仅在主线程的同步命令中借用。
    let parent = unsafe { &*ptr.cast::<NSView>() };
    let id = ns_string!("GitSail.glass");
    let views = parent.subviews();
    let mut existing = views
        .iter()
        .filter(|v| v.identifier().as_deref() == Some(id));
    for region in regions {
        let view = existing.next().unwrap_or_else(|| {
            let effect = NSVisualEffectView::new(mtm);
            effect.setIdentifier(Some(id));
            effect.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
            effect.setMaterial(NSVisualEffectMaterial::HUDWindow);
            effect.setState(NSVisualEffectState::Active);
            effect.setWantsLayer(true);
            parent.addSubview_positioned_relativeTo(&effect, NSWindowOrderingMode::Below, None);
            effect.into_super()
        });
        let y = if parent.isFlipped() {
            region.y
        } else {
            parent.bounds().size.height - region.y - region.height
        };
        view.setFrame(NSRect::new(
            NSPoint::new(region.x, y),
            NSSize::new(region.width, region.height),
        ));
        if let Some(layer) = view.layer() {
            layer.setCornerRadius(region.radius);
            layer.setMasksToBounds(true);
        }
    }
    for view in existing {
        view.removeFromSuperview();
    }
    Ok(())
}
