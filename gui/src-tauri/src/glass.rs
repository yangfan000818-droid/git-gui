use objc2::MainThreadMarker;
use objc2_app_kit::{
    NSUserInterfaceItemIdentification, NSView, NSVisualEffectBlendingMode, NSVisualEffectMaterial,
    NSVisualEffectState, NSVisualEffectView, NSWindow, NSWindowOrderingMode,
    NSWindowTitleVisibility,
};
use objc2_core_graphics::CGMutablePath;
use objc2_foundation::{ns_string, NSPoint, NSRect, NSSize};
use objc2_quartz_core::{CAShapeLayer, CATransaction};
use serde::Deserialize;

#[derive(Deserialize)]
pub(crate) struct GlassRegion {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    radius: f64,
    #[serde(default)]
    chamfer: f64,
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
            let bounds = view.bounds();
            // 关闭隐式动画，避免窗口缩放或浮层尺寸变化时磨砂切角/圆角滞后。
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            if region.chamfer > 0.0 {
                // 复用已有 CAShapeLayer 作为 mask，避免每次同步都创建/丢弃新 layer。
                let shape = match layer
                    .mask()
                    .and_then(|mask| mask.downcast::<CAShapeLayer>().ok())
                {
                    Some(existing) => existing,
                    None => {
                        let created = CAShapeLayer::new();
                        // SAFETY: 主线程持有该 CALayer，mask 生命周期由图层保留。
                        unsafe { layer.setMask(Some(&created)) };
                        created
                    }
                };
                let width = bounds.size.width;
                let height = bounds.size.height;
                // 与 CSS clip-path 严格对齐的对称 8 边形；上下对称，
                // 因此不受 AppKit / CALayer 坐标系翻转影响。
                let c = region.chamfer.min(width / 2.0).min(height / 2.0).max(0.0);
                let path = CGMutablePath::new();
                let null = std::ptr::null();
                // SAFETY: path 为新创建的可变路径，null 表示单位变换。
                unsafe {
                    CGMutablePath::move_to_point(Some(&path), null, c, 0.0);
                    CGMutablePath::add_line_to_point(Some(&path), null, width - c, 0.0);
                    CGMutablePath::add_line_to_point(Some(&path), null, width, c);
                    CGMutablePath::add_line_to_point(Some(&path), null, width, height - c);
                    CGMutablePath::add_line_to_point(Some(&path), null, width - c, height);
                    CGMutablePath::add_line_to_point(Some(&path), null, c, height);
                    CGMutablePath::add_line_to_point(Some(&path), null, 0.0, height - c);
                    CGMutablePath::add_line_to_point(Some(&path), null, 0.0, c);
                }
                CGMutablePath::close_subpath(Some(&path));
                shape.setFrame(bounds);
                shape.setPath(Some(&path));
                layer.setCornerRadius(0.0);
                layer.setMasksToBounds(true);
            } else {
                if layer.mask().is_some() {
                    // SAFETY: 主线程持有该 CALayer，清除 mask 引用。
                    unsafe { layer.setMask(None) };
                }
                layer.setCornerRadius(region.radius);
                layer.setMasksToBounds(true);
            }
            CATransaction::commit();
        }
    }
    for view in existing {
        view.removeFromSuperview();
    }
    Ok(())
}

// 透明主题在 macOS overlay 模式下将自定义 Logo 融入标题栏，
// 隐藏原生窗口标题避免两者在左上角重叠；切回可见标题栏时恢复。
#[tauri::command]
pub(crate) fn set_title_hidden(window: tauri::WebviewWindow, hidden: bool) -> Result<(), String> {
    let _mtm = MainThreadMarker::new().ok_or("窗口标题需要在主线程设置")?;
    let ptr = window.ns_window().map_err(|e| e.to_string())?;
    // SAFETY: Tauri 返回当前窗口持有的 NSWindow，仅在主线程的同步命令中借用。
    let ns_window = unsafe { &*ptr.cast::<NSWindow>() };
    ns_window.setTitleVisibility(if hidden {
        NSWindowTitleVisibility::Hidden
    } else {
        NSWindowTitleVisibility::Visible
    });
    Ok(())
}
