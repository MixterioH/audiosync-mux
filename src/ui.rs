use crate::controller::AppController;
use crate::state::{format_timecode, tr, AudioTrackState, ExportStatus, Language, WaveformData};
use eframe::egui;
use egui::{
    Color32, ColorImage, CornerRadius, CursorIcon, FontId, Pos2, Rect, Sense, Stroke,
    TextureHandle, TextureOptions, Vec2,
};
use std::sync::Arc;

pub struct AudioSyncApp {
    ctrl: Arc<AppController>,
    tokio_handle: tokio::runtime::Handle,
    video_texture: Option<TextureHandle>,
    last_frame_gen: u64,
    last_frame_ts: f64,

    // Interactive timeline drag state
    dragging_playhead: bool,
    was_playing_before_drag: bool,
    dragging_track2: bool,
    drag_track2_start_x: f32,
    drag_track2_start_offset: f64,

    // Remembered Track 2 rect & canvas size for drag-and-drop and resize detection
    last_track2_rect: Option<Rect>,
    last_canvas_size: Vec2,
    timeline_height: f32,
}

impl AudioSyncApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        ctrl: Arc<AppController>,
        tokio_handle: tokio::runtime::Handle,
    ) -> Self {
        let ctx = cc.egui_ctx.clone();
        ctrl.set_repaint_callback(move || {
            ctx.request_repaint();
        });

        // Sleek dark NLE theme
        let mut visuals = egui::Visuals::dark();
        visuals.panel_fill = Color32::from_rgb(20, 22, 26);
        visuals.window_fill = Color32::from_rgb(26, 29, 34);
        visuals.extreme_bg_color = Color32::from_rgb(13, 15, 18);
        cc.egui_ctx.set_visuals(visuals);

        Self {
            ctrl,
            tokio_handle,
            video_texture: None,
            last_frame_gen: 0,
            last_frame_ts: -1.0,
            dragging_playhead: false,
            was_playing_before_drag: false,
            dragging_track2: false,
            drag_track2_start_x: 0.0,
            drag_track2_start_offset: 0.0,
            last_track2_rect: None,
            last_canvas_size: Vec2::ZERO,
            timeline_height: 255.0,
        }
    }

    fn cur_lang(&self) -> Language {
        self.ctrl.state.lock().map(|s| s.language).unwrap_or_default()
    }

    fn spawn_load_video1(&self, path: String) {
        let c = self.ctrl.clone();
        std::thread::spawn(move || {
            if let Err(e) = c.load_video1(&path, None) {
                if let Ok(mut st) = c.state.lock() {
                    st.status_message = format!("Erro: {}", e);
                }
                c.request_repaint();
            }
        });
    }

    fn spawn_load_audio2(&self, path: String) {
        let c = self.ctrl.clone();
        std::thread::spawn(move || {
            if let Err(e) = c.load_audio2(&path, None) {
                if let Ok(mut st) = c.state.lock() {
                    st.status_message = format!("Erro: {}", e);
                }
                c.request_repaint();
            }
        });
    }

    fn open_video1_dialog(&self) {
        let lang = self.cur_lang();
        let ctrl = self.ctrl.clone();
        self.tokio_handle.spawn(async move {
            let file = rfd::AsyncFileDialog::new()
                .set_title(tr(lang, "Select Video 1 (Main Movie)", "Selecionar Vídeo 1 (Filme Principal)"))
                .add_filter(
                    "Video / ISO",
                    &[
                        "mp4", "mkv", "iso", "img", "avi", "mov", "m2ts", "mts", "m2t", "ts",
                        "webm", "m4v", "flv", "wmv", "asf", "mpg", "mpeg", "vob", "ogv", "3gp",
                        "mxf", "dv", "rmvb", "divx", "f4v",
                    ],
                )
                .add_filter("All files", &["*"])
                .pick_file()
                .await;

            if let Some(handle) = file {
                let path = handle.path().to_string_lossy().to_string();
                let c = ctrl.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    if let Err(e) = c.load_video1(&path, None) {
                        if let Ok(mut st) = c.state.lock() {
                            st.status_message = format!("Erro: {}", e);
                        }
                        c.request_repaint();
                    }
                })
                .await;
            }
        });
    }

    fn open_audio2_dialog(&self) {
        let lang = self.cur_lang();
        let ctrl = self.ctrl.clone();
        self.tokio_handle.spawn(async move {
            let file = rfd::AsyncFileDialog::new()
                .set_title(tr(lang, "Select Video 2 or Audio 2", "Selecionar Vídeo 2 ou Áudio 2"))
                .add_filter(
                    "Video / Audio / ISO",
                    &[
                        "mp4", "mkv", "iso", "img", "avi", "mov", "m2ts", "mts", "m2t", "ts",
                        "webm", "m4v", "flv", "wmv", "asf", "mpg", "mpeg", "vob", "ogv", "3gp",
                        "mxf", "ac3", "eac3", "aac", "dts", "dtshd", "thd", "truehd", "wav",
                        "flac", "mp3", "mka", "ogg", "opus", "m4a", "wma", "aiff", "aif", "alac",
                        "ape", "wv", "amr",
                    ],
                )
                .add_filter("All files", &["*"])
                .pick_file()
                .await;

            if let Some(handle) = file {
                let path = handle.path().to_string_lossy().to_string();
                let c = ctrl.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    if let Err(e) = c.load_audio2(&path, None) {
                        if let Ok(mut st) = c.state.lock() {
                            st.status_message = format!("Erro: {}", e);
                        }
                        c.request_repaint();
                    }
                })
                .await;
            }
        });
    }

    fn open_save_output_dialog(&self) {
        let lang = self.cur_lang();
        let ctrl = self.ctrl.clone();
        self.tokio_handle.spawn(async move {
            let file = rfd::AsyncFileDialog::new()
                .set_title(tr(lang, "Save synced video", "Salvar vídeo sincronizado"))
                .add_filter("Matroska (Recommended)", &["mkv"])
                .add_filter("MP4", &["mp4"])
                .set_file_name("filme_sincronizado.mkv")
                .save_file()
                .await;

            if let Some(handle) = file {
                let path = handle.path().to_string_lossy().to_string();
                ctrl.set_output_path(path);
            }
        });
    }

    fn handle_drag_and_drop(&mut self, ctx: &egui::Context) {
        let lang = self.cur_lang();
        let (hovered_count, dropped_files, pointer_pos) = ctx.input(|i| {
            (
                i.raw.hovered_files.len(),
                i.raw.dropped_files.clone(),
                i.pointer.hover_pos().or_else(|| i.pointer.interact_pos()),
            )
        });

        let has_video1 = self
            .ctrl
            .state
            .lock()
            .map(|s| s.video1.is_some())
            .unwrap_or(false);

        let screen_rect = ctx.screen_rect();
        let in_track2_zone = pointer_pos.map_or(false, |pos| {
            if let Some(r) = self.last_track2_rect {
                r.contains(pos)
            } else {
                pos.y > screen_rect.center().y + 60.0
            }
        });

        // Visual drop overlay while dragging files over the window
        if hovered_count > 0 {
            let painter = ctx.layer_painter(egui::LayerId::new(
                egui::Order::Foreground,
                egui::Id::new("drop_overlay"),
            ));
            painter.rect_filled(
                screen_rect,
                0.0,
                Color32::from_rgba_unmultiplied(10, 14, 22, 185),
            );
            let msg = if hovered_count >= 2 {
                tr(lang, "Drop both files:\n1st: Video 1 (Main)  |  2nd: Audio 2", "Solte os 2 arquivos:\n1º → Vídeo 1 (Principal)  |  2º → Áudio 2")
            } else if !has_video1 && !in_track2_zone {
                tr(lang, "Drop the file to load it as Video 1\n(or drop it on the orange layer for Audio 2)", "Solte o arquivo para carregar no Vídeo 1\n(ou arraste sobre a camada laranja para Áudio 2)")
            } else if in_track2_zone {
                tr(lang, "Drop to load into the Audio 2 layer", "Solte para carregar na camada Áudio 2")
            } else {
                tr(lang, "Drop to load as Audio 2\n(or drop on top to replace Video 1)", "Solte para carregar no Áudio 2\n(ou solte no topo se quiser substituir o Vídeo 1)")
            };
            painter.text(
                screen_rect.center(),
                egui::Align2::CENTER_CENTER,
                msg,
                FontId::proportional(20.0),
                Color32::from_rgb(130, 215, 255),
            );
        }

        // Process dropped files
        if !dropped_files.is_empty() {
            let paths: Vec<String> = dropped_files
                .into_iter()
                .filter_map(|f| f.path.map(|p| p.to_string_lossy().to_string()))
                .collect();

            if paths.len() >= 2 {
                self.spawn_load_video1(paths[0].clone());
                self.spawn_load_audio2(paths[1].clone());
            } else if let Some(path) = paths.into_iter().next() {
                if is_audio_only_ext(&path) || in_track2_zone {
                    self.spawn_load_audio2(path);
                } else if !has_video1 {
                    self.spawn_load_video1(path);
                } else {
                    // Video 1 already loaded: drop in top preview replaces Video 1, drop in lower area loads Audio 2
                    let in_top_preview =
                        pointer_pos.map_or(false, |pos| pos.y < screen_rect.center().y);
                    if in_top_preview {
                        self.spawn_load_video1(path);
                    } else {
                        self.spawn_load_audio2(path);
                    }
                }
            }
        }
    }

    fn update_video_texture(&mut self, ctx: &egui::Context) {
        let maybe_frame = {
            let guard = self.ctrl.latest_frame.lock().ok();
            guard.and_then(|g| {
                g.as_ref().and_then(|f| {
                    if f.generation != self.last_frame_gen
                        || (f.timestamp_sec - self.last_frame_ts).abs() > 1e-4
                    {
                        Some(f.clone())
                    } else {
                        None
                    }
                })
            })
        };

        if let Some(frame) = maybe_frame {
            self.last_frame_gen = frame.generation;
            self.last_frame_ts = frame.timestamp_sec;
            let image = ColorImage::from_rgba_unmultiplied([frame.width, frame.height], &frame.rgba);
            match &mut self.video_texture {
                Some(tex) => tex.set(image, TextureOptions::LINEAR),
                None => {
                    self.video_texture = Some(ctx.load_texture(
                        "video_preview",
                        image,
                        TextureOptions::LINEAR,
                    ));
                }
            }
        }
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        if ctx.wants_keyboard_input() {
            return;
        }
        let (space, home, right, left, ctrl_held, shift_held) = ctx.input(|i| {
            (
                i.key_pressed(egui::Key::Space),
                i.key_pressed(egui::Key::Home),
                i.key_pressed(egui::Key::ArrowRight),
                i.key_pressed(egui::Key::ArrowLeft),
                i.modifiers.ctrl || i.modifiers.command,
                i.modifiers.shift,
            )
        });

        if space {
            let _ = self.ctrl.toggle_play();
        }
        if home {
            self.ctrl.seek(0.0);
        }
        if right {
            if ctrl_held {
                self.ctrl.step_frame(1);
            } else {
                let step = if shift_held { 10.0 } else { 5.0 };
                self.ctrl.jump_relative(step);
            }
        }
        if left {
            if ctrl_held {
                self.ctrl.step_frame(-1);
            } else {
                let step = if shift_held { 10.0 } else { 5.0 };
                self.ctrl.jump_relative(-step);
            }
        }
    }

    fn draw_top_bar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("top_toolbar")
            .frame(egui::Frame::NONE.fill(Color32::from_rgb(28, 31, 38)).inner_margin(8.0))
            .show(ctx, |ui| {
                let (mut out_path, mut copy_subs, export_status, export_prog, export_speed, lang) = {
                    let st = self.ctrl.state.lock().unwrap();
                    (
                        st.export.output_path.clone(),
                        st.export.copy_subtitles,
                        st.export.status.clone(),
                        st.export.progress,
                        st.export.speed.clone(),
                        st.language,
                    )
                };

                ui.horizontal_wrapped(|ui| {
                    ui.heading(
                        egui::RichText::new("AudioSync Mux")
                            .color(Color32::from_rgb(100, 200, 255))
                            .strong(),
                    );
                    ui.separator();

                    if ui.button(tr(lang, "📂 Video 1", "📂 Vídeo 1")).clicked() {
                        self.open_video1_dialog();
                    }

                    if ui
                        .button(tr(lang, "🎵 Video 2 / Audio 2", "🎵 Vídeo 2 / Áudio 2"))
                        .clicked()
                    {
                        self.open_audio2_dialog();
                    }

                    ui.separator();

                    ui.label(tr(lang, "Output:", "Saída:"));
                    let te = ui.add(
                        egui::TextEdit::singleline(&mut out_path)
                            .desired_width(225.0)
                            .hint_text("output_synced.mkv"),
                    );
                    if te.changed() {
                        self.ctrl.set_output_path(out_path.clone());
                    }

                    if ui
                        .button("💾...")
                        .on_hover_text(tr(lang, "Choose save location", "Escolher local para salvar"))
                        .clicked()
                    {
                        self.open_save_output_dialog();
                    }

                    if ui
                        .checkbox(&mut copy_subs, tr(lang, "Subtitles", "Legendas"))
                        .on_hover_text(tr(
                            lang,
                            "Copy subtitle streams from Video 1 (MKV only)",
                            "Copiar faixas de legenda do Vídeo 1 (apenas MKV)",
                        ))
                        .changed()
                    {
                        if let Ok(mut st) = self.ctrl.state.lock() {
                            st.export.copy_subtitles = copy_subs;
                        }
                    }

                    if export_status == ExportStatus::Running {
                        let bar_text = format!(
                            "{} {:.0}% ({})",
                            tr(lang, "Exporting", "Exportando"),
                            export_prog * 100.0,
                            export_speed
                        );
                        ui.add(
                            egui::ProgressBar::new(export_prog)
                                .desired_width(145.0)
                                .text(bar_text),
                        );
                        if ui
                            .button(
                                egui::RichText::new(tr(lang, "⏹ Cancel", "⏹ Cancelar"))
                                    .color(Color32::LIGHT_RED),
                            )
                            .clicked()
                        {
                            self.ctrl.cancel_export();
                        }
                    } else {
                        let btn = egui::Button::new(
                            egui::RichText::new(tr(lang, "⚡ Export", "⚡ Exportar"))
                                .color(Color32::WHITE)
                                .strong(),
                        )
                        .fill(Color32::from_rgb(30, 130, 76));
                        if ui.add(btn).clicked() {
                            if let Err(e) = self.ctrl.start_export(None, None) {
                                if let Ok(mut st) = self.ctrl.state.lock() {
                                    st.status_message = format!("Export error: {}", e);
                                }
                            }
                        }
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let lang_label = match lang {
                            Language::En => "🌐 EN",
                            Language::Pt => "🌐 PT",
                        };
                        if ui
                            .button(lang_label)
                            .on_hover_text("Switch language / Trocar idioma (EN / PT)")
                            .clicked()
                        {
                            let next = match lang {
                                Language::En => Language::Pt,
                                Language::Pt => Language::En,
                            };
                            self.ctrl.set_language(next);
                        }
                    });
                });
            });
    }

    fn draw_bottom_timeline(&mut self, ctx: &egui::Context) {
        let lang = self.cur_lang();
        let max_panel_h = (ctx.screen_rect().height() * 0.65).max(260.0);
        self.timeline_height = self.timeline_height.clamp(225.0, max_panel_h);

        egui::TopBottomPanel::bottom("timeline_panel")
            .resizable(false)
            .exact_height(self.timeline_height)
            .frame(egui::Frame::NONE.fill(Color32::from_rgb(18, 20, 24)).inner_margin(6.0))
            .show(ctx, |ui| {
                // Dedicated draggable resize handle at the top edge of the timeline panel
                let (sep_rect, sep_resp) = ui.allocate_exact_size(
                    Vec2::new(ui.available_width(), 6.0),
                    Sense::drag(),
                );
                if sep_resp.hovered() || sep_resp.dragged() {
                    ui.ctx().set_cursor_icon(CursorIcon::ResizeVertical);
                }
                let sep_col = if sep_resp.dragged() {
                    Color32::from_rgb(90, 175, 255)
                } else if sep_resp.hovered() {
                    Color32::from_rgb(70, 90, 120)
                } else {
                    Color32::from_rgb(40, 45, 55)
                };
                let bar_rect = Rect::from_center_size(
                    sep_rect.center(),
                    Vec2::new(60.0, 3.0),
                );
                ui.painter().rect_filled(bar_rect, 2.0, sep_col);

                if sep_resp.dragged() {
                    let dy = sep_resp.drag_delta().y;
                    self.timeline_height = (self.timeline_height - dy).clamp(225.0, max_panel_h);
                    self.ctrl.set_follow_playhead(false);
                }

                let (
                    total_dur,
                    playhead,
                    mut pps,
                    mut scroll_sec,
                    mut follow_playhead,
                    t1_snap,
                    t2_snap,
                    status_msg,
                ) = {
                    let st = self.ctrl.state.lock().unwrap();
                    (
                        st.total_duration(),
                        st.playhead_sec,
                        st.pixels_per_sec,
                        st.scroll_sec,
                        st.follow_playhead,
                        st.track1.clone_meta(),
                        st.track2.clone_meta(),
                        st.status_message.clone(),
                    )
                };

                // Timeline header bar (zoom + follow playhead toggle + export summary)
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(tr(lang, "AUDIO TIMELINE", "TIMELINE DE ÁUDIO"))
                            .strong()
                            .color(Color32::LIGHT_GRAY),
                    );
                    ui.separator();
                    if ui.button("🔍 -").on_hover_text(tr(lang, "Zoom out", "Diminuir zoom")).clicked() {
                        pps = (pps / 1.5).clamp(0.02, 500.0);
                        follow_playhead = false;
                        self.ctrl.set_follow_playhead(false);
                        self.ctrl.set_timeline_view(Some(pps), None);
                    }
                    if ui.button("🔍 +").on_hover_text(tr(lang, "Zoom in", "Aumentar zoom")).clicked() {
                        pps = (pps * 1.5).clamp(0.02, 500.0);
                        follow_playhead = false;
                        self.ctrl.set_follow_playhead(false);
                        self.ctrl.set_timeline_view(Some(pps), None);
                    }
                    if ui.button(tr(lang, "⤢ Fit All", "⤢ Ajustar Tudo")).clicked() {
                        let avail_w = (ui.available_width() - 240.0).max(200.0) as f64;
                        pps = (avail_w / total_dur.max(1.0)).clamp(0.02, 500.0);
                        scroll_sec = 0.0;
                        follow_playhead = false;
                        self.ctrl.set_follow_playhead(false);
                        self.ctrl.set_timeline_view(Some(pps), Some(scroll_sec));
                    }

                    let follow_btn = egui::Button::new(
                        egui::RichText::new(tr(lang, "🎯 Follow Playhead", "🎯 Seguir Ponteiro")).color(if follow_playhead {
                            Color32::WHITE
                        } else {
                            Color32::LIGHT_GRAY
                        }),
                    )
                    .fill(if follow_playhead {
                        Color32::from_rgb(35, 115, 205)
                    } else {
                        Color32::from_rgb(42, 46, 56)
                    });
                    if ui
                        .add(follow_btn)
                        .on_hover_text(tr(lang, "Keeps the timeline scrolling with the red playhead (turns off if you touch the timeline)", "Acompanha automaticamente o ponteiro vermelho na timeline (desativa se você mexer na timeline)"))
                        .clicked()
                    {
                        follow_playhead = !follow_playhead;
                        self.ctrl.set_follow_playhead(follow_playhead);
                        if follow_playhead {
                            let avail_w = (ui.available_width() - 240.0).max(200.0) as f64;
                            let visible_sec = avail_w / pps;
                            scroll_sec = (playhead - visible_sec * 0.25).max(0.0);
                            self.ctrl.set_timeline_view(None, Some(scroll_sec));
                        }
                    }

                    ui.separator();
                    let export_desc = match (t1_snap.is_exported(), t2_snap.is_exported()) {
                        (true, true) => format!(
                            "{} {:+.3}s [Dual-Audio]",
                            tr(lang, "Output: Video 1 + Audio 1 + Audio 2", "Saída: Vídeo 1 + Áudio 1 + Áudio 2"),
                            t2_snap.offset_sec
                        ),
                        (false, true) => format!(
                            "{} {:+.3}s",
                            tr(lang, "Output: Video 1 + New Audio only", "Saída: Vídeo 1 + Apenas Novo Áudio"),
                            t2_snap.offset_sec
                        ),
                        (true, false) => tr(lang, "Output: Video 1 + Original Audio only", "Saída: Vídeo 1 + Apenas Áudio Original").to_string(),
                        (false, false) => tr(lang, "⚠ No audio selected for export!", "⚠ Nenhum áudio selecionado para exportação!").to_string(),
                    };
                    ui.label(
                        egui::RichText::new(export_desc)
                            .small()
                            .color(Color32::from_rgb(160, 220, 175)),
                    );
                });

                ui.add_space(4.0);

                // Main split: Left track headers | Right timeline canvas
                // Generous bottom_chrome_h (68px) prevents egui TopBottomPanel from auto-expanding upward!
                let header_w = 235.0;
                let ruler_h = 24.0;
                let gap_h = 6.0;
                let bottom_chrome_h = 68.0;

                let full_rect = ui.available_rect_before_wrap();
                let canvas_w = (full_rect.width() - header_w - 8.0).max(120.0);
                let track_h = ((full_rect.height() - bottom_chrome_h - ruler_h - gap_h * 2.0) * 0.5)
                    .floor()
                    .clamp(76.0, 220.0);
                let total_canvas_h = ruler_h + track_h * 2.0 + gap_h * 2.0;
                let cur_canvas_size = Vec2::new(canvas_w, full_rect.height());

                // Auto-disable follow_playhead if user resizes the timeline panel or window
                if self.last_canvas_size != Vec2::ZERO
                    && ((cur_canvas_size.x - self.last_canvas_size.x).abs() > 2.0
                        || (cur_canvas_size.y - self.last_canvas_size.y).abs() > 2.0)
                {
                    if follow_playhead {
                        follow_playhead = false;
                        self.ctrl.set_follow_playhead(false);
                    }
                }
                self.last_canvas_size = cur_canvas_size;

                // Keep timeline scrolling smoothly with the playhead while follow_playhead is active
                if follow_playhead {
                    let visible_sec = (canvas_w as f64 / pps).max(0.5);
                    let target_scroll = (playhead - visible_sec * 0.35).clamp(0.0, total_dur);
                    if (target_scroll - scroll_sec).abs() > 0.01 {
                        scroll_sec = target_scroll;
                        self.ctrl.set_timeline_view(None, Some(scroll_sec));
                    }
                }

                ui.horizontal_top(|ui| {
                    // LEFT: Track headers
                    ui.allocate_ui_with_layout(
                        Vec2::new(header_w, total_canvas_h),
                        egui::Layout::top_down(egui::Align::LEFT),
                        |ui| {
                            ui.allocate_space(Vec2::new(header_w, ruler_h + gap_h));
                            self.draw_track_header(ui, 1, &t1_snap, header_w, track_h);
                            ui.add_space(gap_h);
                            self.draw_track_header(ui, 2, &t2_snap, header_w, track_h);
                        },
                    );

                    // RIGHT: Timeline canvas (Ruler + Track 1 + Track 2 + Playhead)
                    let (canvas_rect, response) = ui.allocate_exact_size(
                        Vec2::new(canvas_w, total_canvas_h),
                        Sense::click_and_drag(),
                    );

                    if response.hovered() {
                        let (scroll_delta, ctrl_held, hover_pos) = ui.input(|i| {
                            (
                                i.raw_scroll_delta,
                                i.modifiers.ctrl || i.modifiers.command,
                                i.pointer.hover_pos(),
                            )
                        });
                        if scroll_delta.y.abs() > 0.1 || scroll_delta.x.abs() > 0.1 {
                            if follow_playhead {
                                follow_playhead = false;
                                self.ctrl.set_follow_playhead(false);
                            }
                            if ctrl_held {
                                let factor = if scroll_delta.y > 0.0 { 1.25 } else { 0.8 };
                                let mouse_x = hover_pos
                                    .map(|p| (p.x - canvas_rect.left()) as f64)
                                    .unwrap_or(canvas_w as f64 * 0.5);
                                let time_under_mouse = scroll_sec + mouse_x / pps;
                                let new_pps = (pps * factor).clamp(0.02, 500.0);
                                let new_scroll = (time_under_mouse - mouse_x / new_pps).max(0.0);
                                pps = new_pps;
                                scroll_sec = new_scroll;
                                self.ctrl.set_timeline_view(Some(pps), Some(scroll_sec));
                            } else {
                                let delta_px = if scroll_delta.x.abs() > 0.1 {
                                    -scroll_delta.x
                                } else {
                                    -scroll_delta.y
                                };
                                let new_scroll =
                                    (scroll_sec + delta_px as f64 / pps).clamp(0.0, total_dur);
                                scroll_sec = new_scroll;
                                self.ctrl.set_timeline_view(None, Some(scroll_sec));
                            }
                        }
                    }

                    let ruler_rect =
                        Rect::from_min_size(canvas_rect.min, Vec2::new(canvas_w, ruler_h));
                    let t1_rect = Rect::from_min_size(
                        Pos2::new(canvas_rect.left(), ruler_rect.bottom() + gap_h),
                        Vec2::new(canvas_w, track_h),
                    );
                    let t2_rect = Rect::from_min_size(
                        Pos2::new(canvas_rect.left(), t1_rect.bottom() + gap_h),
                        Vec2::new(canvas_w, track_h),
                    );
                    self.last_track2_rect = Some(t2_rect);

                    let t2_clip_rect = t2_snap.source.as_ref().map(|src| {
                        let x0 = canvas_rect.left()
                            + ((t2_snap.offset_sec - scroll_sec) * pps) as f32;
                        let x1 = canvas_rect.left()
                            + ((t2_snap.offset_sec + src.duration_sec - scroll_sec) * pps) as f32;
                        Rect::from_min_max(
                            Pos2::new(x0.max(canvas_rect.left()), t2_rect.top() + 3.0),
                            Pos2::new(x1.min(canvas_rect.right()), t2_rect.bottom() - 3.0),
                        )
                    });

                    if let (Some(hover), Some(clip_r)) = (response.hover_pos(), t2_clip_rect) {
                        if clip_r.contains(hover) && !ruler_rect.contains(hover) {
                            ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
                        }
                    }

                    if response.drag_started() {
                        if follow_playhead {
                            follow_playhead = false;
                            self.ctrl.set_follow_playhead(false);
                        }
                        if let Some(pos) = response.interact_pointer_pos() {
                            if let Some(clip_r) = t2_clip_rect {
                                if clip_r.contains(pos) && t2_rect.contains(pos) {
                                    self.dragging_track2 = true;
                                    self.drag_track2_start_x = pos.x;
                                    self.drag_track2_start_offset = t2_snap.offset_sec;
                                } else {
                                    self.dragging_playhead = true;
                                    let was_playing = self
                                        .ctrl
                                        .state
                                        .lock()
                                        .map(|s| s.is_playing)
                                        .unwrap_or(false);
                                    self.was_playing_before_drag = was_playing;
                                    if was_playing {
                                        self.ctrl.pause();
                                    }
                                }
                            } else {
                                self.dragging_playhead = true;
                                let was_playing = self
                                    .ctrl
                                    .state
                                    .lock()
                                    .map(|s| s.is_playing)
                                    .unwrap_or(false);
                                self.was_playing_before_drag = was_playing;
                                if was_playing {
                                    self.ctrl.pause();
                                }
                            }
                        }
                    }

                    if self.dragging_track2 {
                        if let Some(pos) = response.interact_pointer_pos() {
                            let dx = (pos.x - self.drag_track2_start_x) as f64;
                            let new_off = self.drag_track2_start_offset + dx / pps;
                            self.ctrl
                                .update_track2(Some(new_off), None, None, None, None);
                        }
                    } else if self.dragging_playhead {
                        if let Some(pos) = response.interact_pointer_pos() {
                            let rel_x = (pos.x - canvas_rect.left()) as f64;
                            let target_time = (scroll_sec + rel_x / pps).clamp(0.0, total_dur);
                            self.ctrl.seek_preview_only(target_time);
                        }
                    } else if response.clicked() {
                        if follow_playhead {
                            follow_playhead = false;
                            self.ctrl.set_follow_playhead(false);
                        }
                        if let Some(pos) = response.interact_pointer_pos() {
                            let rel_x = (pos.x - canvas_rect.left()) as f64;
                            let target_time = (scroll_sec + rel_x / pps).clamp(0.0, total_dur);
                            self.ctrl.seek(target_time);
                        }
                    }

                    if response.drag_stopped() {
                        let resume = self.dragging_playhead && self.was_playing_before_drag;
                        self.dragging_playhead = false;
                        self.was_playing_before_drag = false;
                        self.dragging_track2 = false;
                        if resume {
                            let _ = self.ctrl.play();
                        }
                    }

                    let painter = ui.painter_at(canvas_rect);

                    painter.rect_filled(canvas_rect, 4.0, Color32::from_rgb(13, 15, 19));
                    painter.rect_filled(ruler_rect, 0.0, Color32::from_rgb(26, 29, 36));
                    painter.rect_filled(t1_rect, 3.0, Color32::from_rgb(20, 24, 30));
                    painter.rect_filled(t2_rect, 3.0, Color32::from_rgb(22, 23, 28));

                    draw_time_ruler(&painter, ruler_rect, canvas_rect, scroll_sec, pps);

                    if let Ok(st) = self.ctrl.state.lock() {
                        draw_audio_lane(
                            lang,
                            &painter,
                            t1_rect,
                            canvas_rect.left(),
                            &st.track1,
                            scroll_sec,
                            pps,
                            Color32::from_rgb(28, 72, 92),
                            Color32::from_rgb(72, 200, 240),
                            false,
                        );

                        draw_audio_lane(
                            lang,
                            &painter,
                            t2_rect,
                            canvas_rect.left(),
                            &st.track2,
                            scroll_sec,
                            pps,
                            Color32::from_rgb(98, 62, 24),
                            Color32::from_rgb(255, 180, 68),
                            true,
                        );
                    }

                    let ph_x = canvas_rect.left() + ((playhead - scroll_sec) * pps) as f32;
                    if ph_x >= canvas_rect.left() - 6.0 && ph_x <= canvas_rect.right() + 6.0 {
                        let red = Color32::from_rgb(240, 65, 65);
                        painter.line_segment(
                            [
                                Pos2::new(ph_x, ruler_rect.top()),
                                Pos2::new(ph_x, canvas_rect.bottom()),
                            ],
                            Stroke::new(2.0_f32, red),
                        );
                        painter.add(egui::Shape::convex_polygon(
                            vec![
                                Pos2::new(ph_x - 6.0, ruler_rect.top()),
                                Pos2::new(ph_x + 6.0, ruler_rect.top()),
                                Pos2::new(ph_x, ruler_rect.top() + 11.0),
                            ],
                            red,
                            Stroke::NONE,
                        ));
                    }
                });

                // Horizontal Scrollbar
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.add_space(header_w + 4.0);
                    let visible_sec = (canvas_w as f64 / pps).max(1.0);
                    let max_scroll = (total_dur - visible_sec * 0.5).max(0.0);
                    if max_scroll > 0.1 {
                        let mut sc = scroll_sec.min(max_scroll);
                        let slider = egui::Slider::new(&mut sc, 0.0..=max_scroll)
                            .show_value(false)
                            .trailing_fill(false);
                        if ui.add_sized([canvas_w, 14.0], slider).changed() {
                            if follow_playhead {
                                self.ctrl.set_follow_playhead(false);
                            }
                            self.ctrl.set_timeline_view(None, Some(sc));
                        }
                    }
                });

                // Status bar
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(&status_msg)
                            .small()
                            .color(Color32::from_rgb(170, 180, 195)),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            egui::RichText::new(
                                tr(lang, "Drop videos/audios here | Ctrl+Scroll = Zoom | Drag the orange block to sync", "Arraste vídeos/áudios para cá | Ctrl+Scroll = Zoom | Arraste o bloco laranja para sincronizar"),
                            )
                            .small()
                            .color(Color32::from_rgb(120, 130, 145)),
                        );
                    });
                });
            });
    }

    fn draw_track_header(
        &mut self,
        ui: &mut egui::Ui,
        track_num: u8,
        track: &AudioTrackState,
        width: f32,
        height: f32,
    ) {
        let lang = self.cur_lang();
        let accent = if track_num == 1 {
            Color32::from_rgb(72, 200, 240)
        } else {
            Color32::from_rgb(255, 180, 68)
        };

        egui::Frame::NONE
            .fill(Color32::from_rgb(26, 29, 36))
            .corner_radius(CornerRadius::same(4))
            .inner_margin(6.0)
            .show(ui, |ui| {
                ui.set_min_size(Vec2::new(width - 12.0, height - 12.0));
                ui.set_max_size(Vec2::new(width - 12.0, height - 12.0));

                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(&track.label).strong().small().color(accent));
                });

                ui.horizontal(|ui| {
                    let mute_btn = egui::Button::new(
                        egui::RichText::new("M").strong().color(if track.muted {
                            Color32::WHITE
                        } else {
                            Color32::LIGHT_GRAY
                        }),
                    )
                    .fill(if track.muted {
                        Color32::from_rgb(190, 55, 55)
                    } else {
                        Color32::from_rgb(45, 50, 60)
                    });
                    if ui
                        .add(mute_btn)
                        .on_hover_text(tr(lang, "Mute in preview", "Mutar na pré-visualização"))
                        .clicked()
                    {
                        if track_num == 1 {
                            self.ctrl
                                .update_track1(Some(!track.muted), None, None, None);
                        } else {
                            self.ctrl
                                .update_track2(None, Some(!track.muted), None, None, None);
                        }
                    }

                    let del_label = if track.deleted { tr(lang, "♻ Restore", "♻ Restaurar") } else { tr(lang, "🗑 Delete", "🗑 Excluir") };
                    let del_btn = egui::Button::new(
                        egui::RichText::new(del_label).small().color(if track.deleted {
                            Color32::WHITE
                        } else {
                            Color32::LIGHT_GRAY
                        }),
                    )
                    .fill(if track.deleted {
                        Color32::from_rgb(150, 40, 40)
                    } else {
                        Color32::from_rgb(45, 50, 60)
                    });
                    if ui
                        .add(del_btn)
                        .on_hover_text(tr(lang, "Delete or include this audio in the exported video", "Excluir ou incluir este áudio no vídeo exportado"))
                        .clicked()
                    {
                        if track_num == 1 {
                            self.ctrl
                                .update_track1(None, Some(!track.deleted), None, None);
                        } else {
                            self.ctrl
                                .update_track2(None, None, Some(!track.deleted), None, None);
                        }
                    }

                    let mut vol = track.volume;
                    if ui
                        .add(
                            egui::Slider::new(&mut vol, 0.0..=1.5)
                                .show_value(false)
                                .text("🔊"),
                        )
                        .changed()
                    {
                        if track_num == 1 {
                            self.ctrl.update_track1(None, None, Some(vol), None);
                        } else {
                            self.ctrl.update_track2(None, None, None, Some(vol), None);
                        }
                    }
                });

                ui.horizontal(|ui| {
                    if let Some(src) = &track.source {
                        if src.audio_streams.len() > 1 {
                            let cur_label = src
                                .audio_streams
                                .get(track.stream_index)
                                .map(|s| s.display_label())
                                .unwrap_or_else(|| format!("#{}", track.stream_index));
                            egui::ComboBox::from_id_salt(format!("stream_sel_{}", track_num))
                                .selected_text(egui::RichText::new(cur_label).small())
                                .width(if track_num == 2 { 105.0 } else { 205.0 })
                                .show_ui(ui, |ui| {
                                    for s in &src.audio_streams {
                                        if ui
                                            .selectable_label(
                                                s.audio_index == track.stream_index,
                                                s.display_label(),
                                            )
                                            .clicked()
                                        {
                                            if track_num == 1 {
                                                self.ctrl.update_track1(
                                                    None,
                                                    None,
                                                    None,
                                                    Some(s.audio_index),
                                                );
                                            } else {
                                                self.ctrl.update_track2(
                                                    None,
                                                    None,
                                                    None,
                                                    None,
                                                    Some(s.audio_index),
                                                );
                                            }
                                        }
                                    }
                                });
                        } else if track_num == 1 {
                            if let Some(s) = src.audio_streams.first() {
                                ui.label(
                                    egui::RichText::new(s.display_label())
                                        .small()
                                        .color(Color32::GRAY),
                                );
                            }
                        }
                    } else {
                        ui.label(
                            egui::RichText::new(tr(lang, "No audio", "Sem áudio"))
                                .small()
                                .color(Color32::DARK_GRAY),
                        );
                    }

                    if track_num == 2 {
                        ui.label(egui::RichText::new("Sync:").small());
                        let mut off = track.offset_sec;
                        let dv = egui::DragValue::new(&mut off)
                            .speed(0.01)
                            .fixed_decimals(3)
                            .suffix("s");
                        if ui.add(dv).changed() {
                            self.ctrl
                                .update_track2(Some(off), None, None, None, None);
                        }
                    }
                });
            });
    }

    fn draw_video_preview(&mut self, ctx: &egui::Context) {
        let lang = self.cur_lang();
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(Color32::from_rgb(15, 17, 21)).inner_margin(8.0))
            .show(ctx, |ui| {
                let (v1_info, is_playing, playhead, total_dur, t2_loaded) = {
                    let st = self.ctrl.state.lock().unwrap();
                    (
                        st.video1.clone(),
                        st.is_playing,
                        st.playhead_sec,
                        st.total_duration(),
                        st.track2.source.is_some(),
                    )
                };

                let controls_h = 34.0;
                let preview_h = (ui.available_height() - controls_h - 8.0).max(120.0);
                let preview_w = ui.available_width();

                // Adapt preview decode resolution to monitor DPI & preview viewport size (640x360..1280x720)
                let ppp = ctx.pixels_per_point();
                self.ctrl
                    .set_preview_bounds(preview_w * ppp, preview_h * ppp);

                let (preview_rect, _) =
                    ui.allocate_exact_size(Vec2::new(preview_w, preview_h), Sense::hover());
                let painter = ui.painter_at(preview_rect);
                painter.rect_filled(preview_rect, 6.0, Color32::from_rgb(8, 9, 12));

                if let Some(tex) = &self.video_texture {
                    let tex_size = tex.size_vec2();
                    let scale = (preview_rect.width() / tex_size.x)
                        .min(preview_rect.height() / tex_size.y);
                    let draw_size = tex_size * scale;
                    let draw_rect = Rect::from_center_size(preview_rect.center(), draw_size);
                    painter.image(
                        tex.id(),
                        draw_rect,
                        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                        Color32::WHITE,
                    );
                } else {
                    painter.text(
                        preview_rect.center(),
                        egui::Align2::CENTER_CENTER,
                        tr(lang, "Drag and drop Video 1 (MP4, MKV or ISO) here\nor click 📂 Video 1 above", "Arraste e solte o Vídeo 1 (MP4, MKV ou ISO) aqui\nou clique em 📂 Vídeo 1 acima"),
                        FontId::proportional(16.0),
                        Color32::from_rgb(130, 140, 155),
                    );
                }

                // Top-left video metadata overlay
                if let Some(v1) = &v1_info {
                    let mut badge = format!(
                        "{} • {}x{} • {:.2}fps",
                        v1.video_codec.as_deref().unwrap_or("video").to_uppercase(),
                        v1.width,
                        v1.height,
                        v1.fps
                    );
                    if let Some(note) = &v1.iso_note {
                        badge.push_str(&format!(" • {}", note));
                    }
                    let badge_pos = preview_rect.left_top() + Vec2::new(10.0, 10.0);
                    let galley = painter.layout_no_wrap(
                        badge,
                        FontId::monospace(12.0),
                        Color32::from_rgb(220, 230, 240),
                    );
                    let bg = Rect::from_min_size(
                        badge_pos - Vec2::new(6.0, 3.0),
                        galley.size() + Vec2::new(12.0, 6.0),
                    );
                    painter.rect_filled(bg, 4.0, Color32::from_rgba_unmultiplied(0, 0, 0, 170));
                    painter.galley(badge_pos, galley, Color32::WHITE);
                }

                // Bottom-right timecode overlay
                let tc = format!(
                    "{} / {}",
                    format_timecode(playhead, true),
                    format_timecode(total_dur, false)
                );
                let tc_galley = painter.layout_no_wrap(
                    tc,
                    FontId::monospace(14.0),
                    Color32::from_rgb(255, 220, 120),
                );
                let tc_pos = Pos2::new(
                    preview_rect.right() - tc_galley.size().x - 14.0,
                    preview_rect.bottom() - tc_galley.size().y - 10.0,
                );
                let tc_bg = Rect::from_min_size(
                    tc_pos - Vec2::new(6.0, 3.0),
                    tc_galley.size() + Vec2::new(12.0, 6.0),
                );
                painter.rect_filled(tc_bg, 4.0, Color32::from_rgba_unmultiplied(0, 0, 0, 185));
                painter.galley(tc_pos, tc_galley, Color32::WHITE);

                // YouTube-style 3 centered overlay buttons — ONLY visible when a video is loaded AND mouse hovers over preview.
                // Uses ui.interact() (NOT allocate_rect) so the layout below NEVER shifts!
                let pointer_in_preview = ctx.input(|i| {
                    i.pointer
                        .hover_pos()
                        .map_or(false, |pos| preview_rect.contains(pos))
                });
                if v1_info.is_some() && pointer_in_preview {
                    let center = preview_rect.center();
                    let side_sz = Vec2::splat(48.0);
                    let main_sz = Vec2::splat(70.0);
                    let spacing = 22.0;

                    let left_rect = Rect::from_center_size(
                        Pos2::new(
                            center.x - main_sz.x * 0.5 - spacing - side_sz.x * 0.5,
                            center.y,
                        ),
                        side_sz,
                    );
                    let main_rect = Rect::from_center_size(center, main_sz);
                    let right_rect = Rect::from_center_size(
                        Pos2::new(
                            center.x + main_sz.x * 0.5 + spacing + side_sz.x * 0.5,
                            center.y,
                        ),
                        side_sz,
                    );

                    // Left: Rewind
                    let r_left = ui
                        .interact(left_rect, ui.id().with("ov_rew"), Sense::click())
                        .on_hover_text(tr(lang, "Back 5s (Left | Ctrl+Left previous frame)", "Retroceder 5s (← | Ctrl+← frame anterior)"));
                    let left_bg = if r_left.hovered() {
                        Color32::from_rgba_unmultiplied(20, 24, 32, 225)
                    } else {
                        Color32::from_rgba_unmultiplied(15, 18, 24, 175)
                    };
                    painter.circle_filled(left_rect.center(), side_sz.x * 0.5, left_bg);
                    painter.circle_stroke(
                        left_rect.center(),
                        side_sz.x * 0.5,
                        Stroke::new(1.5_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 80)),
                    );
                    painter.text(
                        left_rect.center(),
                        egui::Align2::CENTER_CENTER,
                        "⏪",
                        FontId::proportional(20.0),
                        Color32::WHITE,
                    );
                    if r_left.clicked() {
                        self.ctrl.jump_relative(-5.0);
                    }

                    // Center (Largest): Play / Stop
                    let r_main = ui
                        .interact(main_rect, ui.id().with("ov_play"), Sense::click())
                        .on_hover_text(if is_playing {
                            tr(lang, "Stop (Space)", "Parar (Espaço)")
                        } else {
                            tr(lang, "Play (Space)", "Play (Espaço)")
                        });
                    let main_bg = if r_main.hovered() {
                        if is_playing {
                            Color32::from_rgba_unmultiplied(210, 70, 55, 235)
                        } else {
                            Color32::from_rgba_unmultiplied(40, 125, 225, 235)
                        }
                    } else {
                        Color32::from_rgba_unmultiplied(15, 18, 24, 195)
                    };
                    painter.circle_filled(main_rect.center(), main_sz.x * 0.5, main_bg);
                    painter.circle_stroke(
                        main_rect.center(),
                        main_sz.x * 0.5,
                        Stroke::new(2.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 140)),
                    );
                    painter.text(
                        main_rect.center() + Vec2::new(if is_playing { 0.0 } else { 2.0 }, 0.0),
                        egui::Align2::CENTER_CENTER,
                        if is_playing { "⏹" } else { "▶" },
                        FontId::proportional(30.0),
                        Color32::WHITE,
                    );
                    if r_main.clicked() {
                        if let Err(e) = self.ctrl.toggle_play() {
                            if let Ok(mut st) = self.ctrl.state.lock() {
                                st.status_message = e;
                            }
                        }
                    }

                    // Right: Forward
                    let r_right = ui
                        .interact(right_rect, ui.id().with("ov_fwd"), Sense::click())
                        .on_hover_text(tr(lang, "Forward 5s (Right | Ctrl+Right next frame)", "Avançar 5s (→ | Ctrl+→ próximo frame)"));
                    let right_bg = if r_right.hovered() {
                        Color32::from_rgba_unmultiplied(20, 24, 32, 225)
                    } else {
                        Color32::from_rgba_unmultiplied(15, 18, 24, 175)
                    };
                    painter.circle_filled(right_rect.center(), side_sz.x * 0.5, right_bg);
                    painter.circle_stroke(
                        right_rect.center(),
                        side_sz.x * 0.5,
                        Stroke::new(1.5_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 80)),
                    );
                    painter.text(
                        right_rect.center(),
                        egui::Align2::CENTER_CENTER,
                        "⏩",
                        FontId::proportional(20.0),
                        Color32::WHITE,
                    );
                    if r_right.clicked() {
                        self.ctrl.jump_relative(5.0);
                    }
                }

                ui.add_space(4.0);

                // Slim Track 2 Fine Sync Controls Bar
                ui.horizontal(|ui| {
                    ui.label(tr(lang, "Sync Audio 2:", "Sincronizar Áudio 2:"));
                    if ui
                        .add_enabled(t2_loaded, egui::Button::new("-100ms"))
                        .clicked()
                    {
                        self.ctrl.nudge_track2(-0.100);
                    }
                    if ui
                        .add_enabled(t2_loaded, egui::Button::new("-10ms"))
                        .clicked()
                    {
                        self.ctrl.nudge_track2(-0.010);
                    }
                    if ui
                        .add_enabled(t2_loaded, egui::Button::new("+10ms"))
                        .clicked()
                    {
                        self.ctrl.nudge_track2(0.010);
                    }
                    if ui
                        .add_enabled(t2_loaded, egui::Button::new("+100ms"))
                        .clicked()
                    {
                        self.ctrl.nudge_track2(0.100);
                    }
                    if ui
                        .add_enabled(t2_loaded, egui::Button::new("🎯 Auto-Sync"))
                        .on_hover_text(
                            tr(lang, "Aligns dubs in different languages by matching explosions, bass and sound effects (+/-120s, ~5ms precision)", "Alinha dublagens de idiomas diferentes comparando explosões, graves e efeitos sonoros (±120s, precisão ~5ms)"),
                        )
                        .clicked()
                    {
                        let c = self.ctrl.clone();
                        std::thread::spawn(move || match c.suggest_auto_sync(120.0) {
                            Ok((off, conf)) => {
                                c.update_track2(Some(off), None, None, None, None);
                                if let Ok(mut st) = c.state.lock() {
                                    st.status_message = format!(
                                        "Auto-Sync applied: {:+.3}s (correlation {:.2})",
                                        off, conf
                                    );
                                }
                                c.request_repaint();
                            }
                            Err(e) => {
                                if let Ok(mut st) = c.state.lock() {
                                    st.status_message = format!("Auto-Sync: {}", e);
                                }
                                c.request_repaint();
                            }
                        });
                    }
                });
            });
    }
}

impl Drop for AudioSyncApp {
    fn drop(&mut self) {
        self.ctrl.pause();
    }
}

impl eframe::App for AudioSyncApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.handle_shortcuts(ctx);
        self.update_video_texture(ctx);

        self.draw_top_bar(ctx);
        self.draw_bottom_timeline(ctx);
        self.draw_video_preview(ctx);

        // Handle drag-and-drop after layout so overlay renders on top & last_track2_rect is fresh
        self.handle_drag_and_drop(ctx);

        let need_poll = {
            let st = self.ctrl.state.lock().unwrap();
            st.is_playing
                || st.track1.waveform.loading
                || st.track2.waveform.loading
                || st.export.status == ExportStatus::Running
        };
        if need_poll {
            ctx.request_repaint_after(std::time::Duration::from_millis(33));
        }
    }
}

fn is_audio_only_ext(path: &str) -> bool {
    let lower = path.to_lowercase();
    [
        ".ac3", ".eac3", ".aac", ".dts", ".wav", ".flac", ".mp3", ".mka", ".ogg", ".opus", ".m4a",
        ".wma", ".aiff",
    ]
    .iter()
    .any(|ext| lower.ends_with(ext))
}

fn draw_time_ruler(
    painter: &egui::Painter,
    ruler_rect: Rect,
    canvas_rect: Rect,
    scroll_sec: f64,
    pps: f64,
) {
    let intervals = [
        0.1, 0.25, 0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0, 600.0, 900.0, 1800.0,
        3600.0,
    ];
    let step = intervals
        .iter()
        .copied()
        .find(|&iv| iv * pps >= 85.0)
        .unwrap_or(3600.0);

    let visible_sec = canvas_rect.width() as f64 / pps;
    let first_tick = (scroll_sec / step).floor() * step;
    let end_time = scroll_sec + visible_sec + step;

    let mut t = first_tick.max(0.0);
    while t <= end_time {
        let x = canvas_rect.left() + ((t - scroll_sec) * pps) as f32;
        if x >= canvas_rect.left() - 1.0 && x <= canvas_rect.right() + 1.0 {
            painter.line_segment(
                [
                    Pos2::new(x, ruler_rect.bottom() - 8.0),
                    Pos2::new(x, ruler_rect.bottom()),
                ],
                Stroke::new(1.0_f32, Color32::from_rgb(130, 140, 155)),
            );
            painter.line_segment(
                [
                    Pos2::new(x, ruler_rect.bottom()),
                    Pos2::new(x, canvas_rect.bottom()),
                ],
                Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 14)),
            );
            let lbl = format_timecode(t, step < 1.0);
            painter.text(
                Pos2::new(x + 3.0, ruler_rect.top() + 4.0),
                egui::Align2::LEFT_TOP,
                lbl,
                FontId::monospace(10.5),
                Color32::from_rgb(175, 185, 200),
            );
        }
        t += step;
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_audio_lane(
    lang: Language,
    painter: &egui::Painter,
    lane_rect: Rect,
    canvas_left: f32,
    track: &AudioTrackState,
    scroll_sec: f64,
    pps: f64,
    clip_bg: Color32,
    wave_color: Color32,
    is_draggable: bool,
) {
    let Some(src) = &track.source else {
        painter.text(
            lane_rect.center(),
            egui::Align2::CENTER_CENTER,
            if is_draggable {
                tr(lang, "Drop Video 2 / New Audio here to see the waveform and sync", "Arraste o Vídeo 2 / Novo Áudio aqui para ver a waveform e sincronizar")
            } else {
                tr(lang, "No original audio loaded", "Sem áudio original carregado")
            },
            FontId::proportional(12.5),
            Color32::from_rgb(95, 102, 115),
        );
        return;
    };

    let start_sec = track.offset_sec;
    let end_sec = start_sec + src.duration_sec;

    let raw_x0 = canvas_left + ((start_sec - scroll_sec) * pps) as f32;
    let raw_x1 = canvas_left + ((end_sec - scroll_sec) * pps) as f32;

    let vis_x0 = raw_x0.max(lane_rect.left());
    let vis_x1 = raw_x1.min(lane_rect.right());

    if vis_x1 <= vis_x0 {
        return;
    }

    let clip_rect = Rect::from_min_max(
        Pos2::new(vis_x0, lane_rect.top() + 3.0),
        Pos2::new(vis_x1, lane_rect.bottom() - 3.0),
    );

    let bg = if track.deleted {
        Color32::from_rgb(45, 28, 30)
    } else if track.muted {
        Color32::from_rgba_unmultiplied(clip_bg.r(), clip_bg.g(), clip_bg.b(), 110)
    } else {
        clip_bg
    };

    let w_col = if track.deleted {
        Color32::from_rgb(110, 75, 75)
    } else if track.muted {
        Color32::from_rgba_unmultiplied(wave_color.r(), wave_color.g(), wave_color.b(), 95)
    } else {
        wave_color
    };

    painter.rect_filled(clip_rect, 4.0, bg);
    painter.rect_stroke(
        clip_rect,
        4.0,
        Stroke::new(
            1.0_f32,
            if track.deleted {
                Color32::from_rgb(180, 60, 60)
            } else {
                wave_color
            },
        ),
        egui::StrokeKind::Inside,
    );

    draw_waveform_peaks(
        painter,
        clip_rect,
        canvas_left,
        &track.waveform,
        start_sec,
        scroll_sec,
        pps,
        w_col,
    );

    let mut tag = std::path::Path::new(&src.path)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(&src.path)
        .to_string();
    if is_draggable {
        tag.push_str(&format!("  [Offset: {:+.3}s - drag]", track.offset_sec));
    }
    if track.deleted {
        tag.push_str(tr(lang, "  [EXCLUDED FROM EXPORT]", "  [EXCLUÍDO DA EXPORTAÇÃO]"));
    } else if track.muted {
        tag.push_str(tr(lang, "  [MUTED]", "  [MUDO]"));
    }
    if track.waveform.loading {
        tag.push_str(&format!(
            "  (waveform {:.0}%...)",
            track.waveform.progress * 100.0
        ));
    }

    painter.text(
        clip_rect.left_top() + Vec2::new(6.0, 3.0),
        egui::Align2::LEFT_TOP,
        tag,
        FontId::proportional(11.0),
        Color32::from_rgba_unmultiplied(240, 245, 250, 220),
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_waveform_peaks(
    painter: &egui::Painter,
    clip_rect: Rect,
    canvas_left: f32,
    wf: &WaveformData,
    track_offset_sec: f64,
    scroll_sec: f64,
    pps: f64,
    color: Color32,
) {
    if wf.peaks.is_empty() || wf.peaks_per_sec <= 0.0 {
        return;
    }

    let mid_y = clip_rect.center().y + 5.0;
    let half_h = (clip_rect.height() * 0.5 - 12.0).max(4.0);
    let wf_pps = wf.peaks_per_sec as f64;
    let total_peaks = wf.peaks.len();

    painter.line_segment(
        [
            Pos2::new(clip_rect.left(), mid_y),
            Pos2::new(clip_rect.right(), mid_y),
        ],
        Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 30)),
    );

    let x_start = clip_rect.left().floor() as i32;
    let x_end = clip_rect.right().ceil() as i32;

    for px in x_start..x_end {
        let t0 = scroll_sec + ((px as f32 - canvas_left) as f64) / pps - track_offset_sec;
        let t1 = scroll_sec + (((px + 1) as f32 - canvas_left) as f64) / pps - track_offset_sec;
        if t1 < 0.0 {
            continue;
        }
        let i0 = ((t0.max(0.0) * wf_pps).floor() as usize).min(total_peaks);
        let i1 = ((t1.max(0.0) * wf_pps).ceil() as usize)
            .max(i0 + 1)
            .min(total_peaks);
        if i0 >= total_peaks {
            break;
        }

        let mut min_v = 0.0f32;
        let mut max_v = 0.0f32;
        for &(mn, mx) in &wf.peaks[i0..i1] {
            if mn < min_v {
                min_v = mn;
            }
            if mx > max_v {
                max_v = mx;
            }
        }

        let y_top = mid_y - max_v * half_h;
        let y_bot = mid_y - min_v * half_h;
        let x = px as f32 + 0.5;
        painter.line_segment(
            [Pos2::new(x, y_top), Pos2::new(x, y_bot.max(y_top + 1.0))],
            Stroke::new(1.0_f32, color),
        );
    }
}
