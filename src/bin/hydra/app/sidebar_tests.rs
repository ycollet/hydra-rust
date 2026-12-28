use super::{HydraApp, Session, egui};

fn application(ctx: &egui::Context) -> HydraApp {
    ctx.style_mut(|style| style.animation_time = 0.0);
    HydraApp::from_session(
        ctx,
        None,
        crate::CliArgs::default(),
        Session::default(),
        #[cfg(feature = "nsm")]
        None,
    )
}

fn frame(
    app: &mut HydraApp,
    ctx: &egui::Context,
    events: Vec<egui::Event>,
    modifiers: egui::Modifiers,
) -> egui::FullOutput {
    ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 1800.0),
            )),
            events,
            modifiers,
            ..Default::default()
        },
        |ctx| app.show_sidebar(ctx),
    )
}

fn text_rect(output: &egui::FullOutput, label: &str) -> egui::Rect {
    let shape = output
        .shapes
        .iter()
        .find(|shape| {
            matches!(&shape.shape, egui::Shape::Text(text) if text.galley.job.text == label)
        })
        .unwrap_or_else(|| panic!("Missing sidebar label: {label}"));
    let egui::Shape::Text(text) = &shape.shape else {
        unreachable!()
    };
    let rect = text.galley.rect.translate(text.pos.to_vec2());
    assert!(
        rect.left() >= shape.clip_rect.left() - 0.5
            && rect.right() <= shape.clip_rect.right() + 0.5,
        "Sidebar label is clipped: {label}: {rect:?}, clip: {:?}",
        shape.clip_rect
    );
    rect
}

fn click(position: egui::Pos2, modifiers: egui::Modifiers) -> Vec<egui::Event> {
    vec![
        egui::Event::PointerMoved(position),
        egui::Event::PointerButton {
            pos: position,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers,
        },
        egui::Event::PointerButton {
            pos: position,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers,
        },
    ]
}

#[test]
fn bank_slots_fit_sidebar_and_last_slot_is_clickable() {
    let ctx = egui::Context::default();
    let mut app = application(&ctx);
    let _ = frame(&mut app, &ctx, Vec::new(), egui::Modifiers::NONE);
    let output = frame(&mut app, &ctx, Vec::new(), egui::Modifiers::NONE);
    if cfg!(feature = "javascript") {
        let position = text_rect(&output, "JavaScript runtime limits").center();
        let _ = frame(
            &mut app,
            &ctx,
            click(position, egui::Modifiers::NONE),
            egui::Modifiers::NONE,
        );
    }
    let output = frame(&mut app, &ctx, Vec::new(), egui::Modifiers::NONE);
    for slot in 0..16 {
        text_rect(&output, &format!("{slot:X}"));
    }
    app.code = "osc(10).out()".into();
    let position = text_rect(&output, "F").center();
    let _ = frame(
        &mut app,
        &ctx,
        click(position, egui::Modifiers::SHIFT),
        egui::Modifiers::SHIFT,
    );
    assert_eq!(app.banks[0].slots[15].as_ref().unwrap().code, app.code);
}

#[cfg(feature = "javascript")]
#[test]
fn runtime_limit_labels_fit_after_sidebar_resize() {
    let ctx = egui::Context::default();
    let mut app = application(&ctx);
    let _ = frame(&mut app, &ctx, Vec::new(), egui::Modifiers::NONE);
    let output = frame(&mut app, &ctx, Vec::new(), egui::Modifiers::NONE);
    let position = text_rect(&output, "JavaScript runtime limits").center();
    let _ = frame(
        &mut app,
        &ctx,
        click(position, egui::Modifiers::NONE),
        egui::Modifiers::NONE,
    );
    let output = frame(&mut app, &ctx, Vec::new(), egui::Modifiers::NONE);
    text_rect(&output, "Promise jobs");
    let left = ctx.available_rect().right();
    let start = egui::pos2(left, 200.0);
    let end = start + egui::vec2(40.0, 0.0);
    let _ = frame(
        &mut app,
        &ctx,
        vec![
            egui::Event::PointerMoved(start),
            egui::Event::PointerButton {
                pos: start,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
        ],
        egui::Modifiers::NONE,
    );
    let _ = frame(
        &mut app,
        &ctx,
        vec![egui::Event::PointerMoved(end)],
        egui::Modifiers::NONE,
    );
    let _ = frame(
        &mut app,
        &ctx,
        vec![egui::Event::PointerButton {
            pos: end,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        }],
        egui::Modifiers::NONE,
    );
    let output = frame(&mut app, &ctx, Vec::new(), egui::Modifiers::NONE);
    for label in [
        "Time (ms)",
        "Heap (MiB)",
        "Stack (KiB)",
        "Script (KiB)",
        "Library (KiB)",
        "Loaded (MiB)",
        "Promise jobs",
    ] {
        text_rect(&output, label);
    }
    for slot in 0..16 {
        text_rect(&output, &format!("{slot:X}"));
    }
    assert!(ctx.available_rect().right() >= left + 39.0);
}
