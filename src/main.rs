// bgtrim · 后台内存管家 —— egui 界面（引擎线程独立，隐藏到托盘后几乎零开销）
#![windows_subsystem = "windows"]

mod engine;
mod sys;

use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use eframe::egui;
use egui::{
    pos2, vec2, Align, Align2, Color32, FontId, Frame, Layout, Margin, Rect, RichText, Sense,
    Stroke,
};
use tray_icon::menu::{Menu, MenuEvent, MenuItem};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use engine::{Cmd, Config, Level, Shared, Snapshot};

const BG0: Color32 = Color32::from_rgb(9, 11, 15);
const BG1: Color32 = Color32::from_rgb(13, 16, 21);
const CARD: Color32 = Color32::from_rgb(20, 24, 31);
const CARD2: Color32 = Color32::from_rgb(28, 33, 42);
const LINE: Color32 = Color32::from_rgb(36, 42, 52);
const TRACK: Color32 = Color32::from_rgb(30, 35, 44);
const MUTED: Color32 = Color32::from_rgb(132, 141, 155);
const DIM: Color32 = Color32::from_rgb(96, 104, 117);
const TEXT: Color32 = Color32::from_rgb(232, 237, 245);
const ACCENT: Color32 = Color32::from_rgb(74, 140, 255);
const GOOD: Color32 = Color32::from_rgb(63, 211, 155);
const WARN: Color32 = Color32::from_rgb(255, 191, 92);
const BAD: Color32 = Color32::from_rgb(255, 107, 122);

#[derive(Clone, Copy, PartialEq)]
enum Sort {
    Ws,
    Cpu,
    Name,
}

enum UiEvt {
    Show,
    Trim,
    ToggleAuto,
    Quit,
}

struct App {
    shared: Shared,
    tx: mpsc::Sender<Cmd>,
    evt_rx: mpsc::Receiver<UiEvt>,
    _tray: Option<TrayIcon>,
    cfg: Config,
    search: String,
    sort: Sort,
    hidden: bool,
    quitting: bool,
    to_tray: bool,
    autostart: bool,
}

impl App {
    fn new(
        cc: &eframe::CreationContext<'_>,
        shared: Shared,
        tx: mpsc::Sender<Cmd>,
        evt_rx: mpsc::Receiver<UiEvt>,
        tray: Option<TrayIcon>,
    ) -> Self {
        setup_style(&cc.egui_ctx);
        let to_tray = tray.is_some();
        Self {
            shared,
            tx,
            evt_rx,
            _tray: tray,
            cfg: engine::load_config(),
            search: String::new(),
            sort: Sort::Ws,
            hidden: false,
            quitting: false,
            to_tray,
            autostart: sys::autostart_enabled(),
        }
    }

    fn handle_events(&mut self, ctx: &egui::Context) {
        while let Ok(ev) = self.evt_rx.try_recv() {
            match ev {
                UiEvt::Show => {
                    self.hidden = false;
                    self.tx.send(Cmd::Visible(true)).ok();
                    sys::show_main_window();
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                    ctx.request_repaint();
                }
                UiEvt::Trim => {
                    self.tx.send(Cmd::Sweep { force: true }).ok();
                }
                UiEvt::ToggleAuto => {
                    self.cfg.auto = !self.cfg.auto;
                    self.tx.send(Cmd::SetConfig(self.cfg.clone())).ok();
                }
                UiEvt::Quit => {
                    self.quitting = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }

        if ctx.input(|i| i.viewport().close_requested()) && !self.quitting && self.to_tray {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            sys::hide_main_window();
            self.hidden = true;
            self.tx.send(Cmd::Visible(false)).ok();
        }
    }

    fn snapshot(&self) -> Arc<Snapshot> {
        self.shared
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|_| Arc::new(Snapshot::default()))
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.handle_events(ctx);
        if self.hidden {
            // 隐藏后窗口不再产生重绘，事件靠后台线程直接调 viewport 命令唤回
            return;
        }

        let snap = self.snapshot();
        if self.cfg != snap.cfg && !ctx.input(|i| i.pointer.any_down()) {
            self.cfg = snap.cfg.clone();
        }

        egui::TopBottomPanel::bottom("status")
            .frame(Frame::none().fill(BG0).inner_margin(Margin {
                left: 18.0,
                right: 18.0,
                top: 4.0,
                bottom: 6.0,
            }))
            .show(ctx, |ui| self.status(ui, &snap));

        egui::CentralPanel::default()
            .frame(Frame::none().fill(BG0).inner_margin(Margin {
                left: 18.0,
                right: 18.0,
                top: 6.0,
                bottom: 4.0,
            }))
            .show(ctx, |ui| {
                self.header(ui, &snap);
                ui.add_space(8.0);
                self.cards(ui, &snap);
                ui.add_space(8.0);
                self.chart(ui, &snap);
                ui.add_space(8.0);
                self.controls(ui, &snap);
                ui.add_space(8.0);
                self.table(ui, &snap);
            });

        ctx.request_repaint_after(Duration::from_millis(900));
    }
}

impl App {
    fn header(&mut self, ui: &mut egui::Ui, snap: &Snapshot) {
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 62.0), Sense::hover());
        let p = ui.painter();
        let used = if snap.info.total > 0.0 {
            snap.info.used() / snap.info.total * 100.0
        } else {
            0.0
        };

        p.circle_filled(pos2(rect.left() + 6.0, rect.top() + 18.0), 5.0, ACCENT);
        p.text(
            pos2(rect.left() + 18.0, rect.top() + 4.0),
            Align2::LEFT_TOP,
            "bgtrim",
            FontId::proportional(24.0),
            TEXT,
        );
        p.text(
            pos2(rect.left() + 19.0, rect.top() + 34.0),
            Align2::LEFT_TOP,
            "后台内存管家 · 只收缩不结束",
            FontId::proportional(11.0),
            MUTED,
        );

        let col = if used > 85.0 {
            BAD
        } else if used > 70.0 {
            WARN
        } else {
            GOOD
        };
        p.text(
            pos2(rect.right(), rect.top() - 4.0),
            Align2::RIGHT_TOP,
            format!("{:.0}%", used),
            FontId::proportional(27.0),
            col,
        );
        p.text(
            pos2(rect.right(), rect.top() + 30.0),
            Align2::RIGHT_TOP,
            format!(
                "可用 {:.1} GB  /  共 {:.0} GB",
                snap.info.avail / sys::GIB,
                snap.info.total / sys::GIB
            ),
            FontId::proportional(11.0),
            MUTED,
        );
        let track = Rect::from_min_size(
            pos2(rect.right() - 168.0, rect.top() + 48.0),
            vec2(168.0, 4.0),
        );
        p.rect_filled(track, 2.0, TRACK);
        let fill = Rect::from_min_size(track.min, vec2(168.0 * (used / 100.0) as f32, 4.0));
        p.rect_filled(fill, 2.0, col);
    }

    fn cards(&mut self, ui: &mut egui::Ui, snap: &Snapshot) {
        let gap = 9.0;
        let w = ((ui.available_width() - gap * 4.0) / 5.0).max(110.0);
        let avail_pct = snap.info.avail_pct();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            stat_card(
                ui,
                w,
                "使用中",
                &format!("{:.1}", snap.info.used() / sys::GIB),
                "GB",
                &format!("物理 {:.0} GB", snap.info.total / sys::GIB),
                TEXT,
            );
            stat_card(
                ui,
                w,
                "可用",
                &format!("{:.1}", snap.info.avail / sys::GIB),
                "GB",
                &format!("{:.0}% 空闲", avail_pct),
                if avail_pct < 15.0 {
                    BAD
                } else if avail_pct < 30.0 {
                    WARN
                } else {
                    GOOD
                },
            );
            stat_card(
                ui,
                w,
                "提交",
                &format!("{:.1}", snap.info.commit / sys::GIB),
                "GB",
                &format!("上限 {:.0} GB", snap.info.limit / sys::GIB),
                ACCENT,
            );
            stat_card(
                ui,
                w,
                "进程",
                &format!("{}", snap.info.process_count),
                "",
                "当前会话可见",
                MUTED,
            );
            stat_card(
                ui,
                w,
                "已回收",
                &format!("{:.0}", snap.freed as f64 / 1048576.0),
                "MB",
                &format!("{} 次收缩", snap.sweeps),
                GOOD,
            );
        });
    }

    fn chart(&mut self, ui: &mut egui::Ui, snap: &Snapshot) {
        card_frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("内存占用").size(11.5).color(MUTED));
                ui.add_space(10.0);
                ui.label(
                    RichText::new(format!("峰值 {:.0}%   均值 {:.0}%", snap.peak, snap.avg))
                        .size(10.0)
                        .color(DIM),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(RichText::new("最近 4 分钟").size(10.0).color(DIM));
                });
            });
            ui.add_space(2.0);
            spark(ui, &snap.history);
        });
    }

    fn controls(&mut self, ui: &mut egui::Ui, snap: &Snapshot) {
        let mut changed = false;
        card_frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                changed |= switch(ui, &mut self.cfg.auto).changed();
                ui.add_space(6.0);
                ui.label(
                    RichText::new("自动收缩")
                        .size(12.0)
                        .color(if self.cfg.auto { TEXT } else { MUTED }),
                );
                ui.add_space(14.0);
                if ui
                    .add(
                        egui::Button::new(
                            RichText::new("立即收缩").size(12.0).color(Color32::WHITE),
                        )
                        .fill(ACCENT)
                        .rounding(7.0)
                        .min_size(vec2(78.0, 24.0)),
                    )
                    .clicked()
                {
                    self.tx.send(Cmd::Sweep { force: true }).ok();
                }
                ui.add_space(6.0);
                if ui
                    .add(
                        egui::Button::new(RichText::new("重置参数").size(11.0).color(MUTED))
                            .fill(CARD2)
                            .rounding(7.0)
                            .min_size(vec2(68.0, 24.0)),
                    )
                    .clicked()
                {
                    self.cfg = Config::default();
                    self.tx.send(Cmd::Reset).ok();
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let txt = if snap.cfg.auto {
                        format!(
                            "下一轮 {:02}:{:02}",
                            snap.next_in as i64 / 60,
                            snap.next_in as i64 % 60
                        )
                    } else {
                        "自动已关闭".to_string()
                    };
                    ui.label(RichText::new(txt).size(10.0).color(DIM));
                });
            });

            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().slider_width = 70.0;
                changed |= mini_slider(ui, "间隔", &mut self.cfg.interval, 30.0..=900.0, "s", 0);
                changed |= mini_slider(ui, "门槛", &mut self.cfg.min_mb, 100.0..=2000.0, "MB", 0);
                changed |=
                    mini_slider(ui, "空闲CPU", &mut self.cfg.idle_cpu, 0.2..=10.0, "%", 1);
                changed |=
                    mini_slider(ui, "压力线", &mut self.cfg.avail_below, 5.0..=60.0, "%", 0);
            });

            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("搜索").size(10.5).color(DIM));
                Frame::none()
                    .fill(BG1)
                    .stroke(Stroke::new(1.0_f32, LINE))
                    .rounding(6.0)
                    .inner_margin(Margin {
                        left: 7.0,
                        right: 7.0,
                        top: 3.0,
                        bottom: 3.0,
                    })
                    .show(ui, |ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut self.search)
                                .hint_text(RichText::new("进程名").size(11.0).color(DIM))
                                .desired_width(104.0)
                                .frame(false)
                                .font(FontId::proportional(11.5)),
                        );
                    });
                ui.add_space(8.0);
                for (s, name) in [(Sort::Ws, "工作集"), (Sort::Cpu, "CPU"), (Sort::Name, "名称")] {
                    let active = self.sort == s;
                    let btn = egui::Button::new(
                        RichText::new(name)
                            .size(10.5)
                            .color(if active { ACCENT } else { MUTED }),
                    )
                    .fill(if active { CARD2 } else { Color32::TRANSPARENT })
                    .stroke(Stroke::new(
                        1.0_f32,
                        if active {
                            ACCENT.gamma_multiply(0.5)
                        } else {
                            LINE
                        },
                    ))
                    .rounding(6.0)
                    .min_size(vec2(46.0, 20.0));
                    if ui.add(btn).clicked() {
                        self.sort = s;
                    }
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if self.to_tray {
                        ui.label(RichText::new("关闭窗口 = 收进托盘").size(10.0).color(DIM));
                    }
                    ui.add_space(10.0);
                    if switch(ui, &mut self.autostart).changed() {
                        if !sys::set_autostart(self.autostart) {
                            self.autostart = !self.autostart;
                        }
                    }
                    ui.label(RichText::new("开机自启").size(10.0).color(DIM));
                });
            });
        });

        if changed {
            self.tx.send(Cmd::SetConfig(self.cfg.clone())).ok();
        }
    }

    fn table(&mut self, ui: &mut egui::Ui, snap: &Snapshot) {
        let query = self.search.to_ascii_lowercase();
        let mut rows: Vec<&sys::ProcRow> = snap
            .rows
            .iter()
            .filter(|r| r.ws >= 5 * 1024 * 1024)
            .filter(|r| query.is_empty() || r.name.to_ascii_lowercase().contains(&query))
            .collect();
        match self.sort {
            Sort::Ws => rows.sort_by(|a, b| b.ws.cmp(&a.ws)),
            Sort::Cpu => rows.sort_by(|a, b| {
                b.cpu
                    .partial_cmp(&a.cpu)
                    .unwrap_or(std::cmp::Ordering::Equal)
            }),
            Sort::Name => rows.sort_by(|a, b| {
                a.name
                    .to_ascii_lowercase()
                    .cmp(&b.name.to_ascii_lowercase())
            }),
        }
        rows.truncate(shown_rows(ui.available_height()));

        let idle = self.cfg.idle_cpu as f64;
        let mut action: Option<(u8, u32)> = None;
        let cw = ui.available_width();
        let left_w = (cw * 0.64 - 8.0).max(430.0);
        let right_w = (cw - left_w - 14.0).max(180.0);

        card_frame().show(ui, |ui| {
            ui.set_min_width(cw - 28.0);
            ui.horizontal_top(|ui| {
                ui.allocate_ui_with_layout(
                    vec2(left_w, 0.0),
                    Layout::top_down(Align::Min),
                    |ui| {
                        ui.set_min_width(left_w - 14.0);
                        ui.label(RichText::new("进程").size(11.5).color(MUTED));
                        ui.add_space(6.0);
                        egui::Grid::new("proc")
                            .num_columns(6)
                            .spacing([10.0, 6.0])
                            .show(ui, |ui| {
                                let heads: [(&str, f32); 6] = [
                                    ("名称", 170.0),
                                    ("PID", 52.0),
                                    ("工作集", 62.0),
                                    ("CPU", 46.0),
                                    ("状态", 52.0),
                                    ("", 80.0),
                                ];
                                for (h, w) in heads {
                                    ui.add_sized(
                                        [w, 14.0],
                                        egui::Label::new(
                                            RichText::new(h).size(9.5).color(DIM),
                                        ),
                                    );
                                }
                                ui.end_row();

                                for r in &rows {
                                    let ws_mb = r.ws as f64 / 1048576.0;
                                    ui.add_sized(
                                        [170.0, 18.0],
                                        egui::Label::new(
                                            RichText::new(short(&r.name, 24))
                                                .size(11.5)
                                                .color(TEXT),
                                        ),
                                    );
                                    ui.add_sized(
                                        [52.0, 18.0],
                                        egui::Label::new(
                                            RichText::new(r.pid.to_string()).size(10.5).color(DIM),
                                        ),
                                    );
                                    ui.add_sized(
                                        [62.0, 18.0],
                                        egui::Label::new(
                                            RichText::new(format!("{:.0} MB", ws_mb))
                                                .size(11.0)
                                                .color(if ws_mb > 800.0 { WARN } else { TEXT }),
                                        ),
                                    );
                                    ui.add_sized(
                                        [46.0, 18.0],
                                        egui::Label::new(
                                            RichText::new(format!("{:.1}%", r.cpu))
                                                .size(10.5)
                                                .color(if r.cpu > 20.0 { WARN } else { DIM }),
                                        ),
                                    );
                                    let (tag, color) = if r.protected {
                                        ("受保护", DIM)
                                    } else if r.foreground {
                                        ("前台", ACCENT)
                                    } else if r.cpu > idle {
                                        ("运行中", WARN)
                                    } else {
                                        ("可收缩", GOOD)
                                    };
                                    ui.add_sized(
                                        [52.0, 18.0],
                                        egui::Label::new(
                                            RichText::new(tag).size(10.0).color(color),
                                        ),
                                    );
                                    ui.horizontal(|ui| {
                                        let enabled = !r.protected && !r.foreground;
                                        if ui
                                            .add_enabled(
                                                enabled,
                                                egui::Button::new(
                                                    RichText::new("收缩")
                                                        .size(9.5)
                                                        .color(if enabled { TEXT } else { DIM }),
                                                )
                                                .fill(CARD2)
                                                .rounding(5.0)
                                                .min_size(vec2(34.0, 17.0)),
                                            )
                                            .clicked()
                                        {
                                            action = Some((0, r.pid));
                                        }
                                        if ui
                                            .add(
                                                egui::Button::new(
                                                    RichText::new("忽略").size(9.5).color(DIM),
                                                )
                                                .fill(Color32::TRANSPARENT)
                                                .stroke(Stroke::new(1.0_f32, LINE))
                                                .rounding(5.0)
                                                .min_size(vec2(34.0, 17.0)),
                                            )
                                            .clicked()
                                        {
                                            action = Some((1, r.pid));
                                        }
                                    });
                                    ui.end_row();
                                }
                            });
                    },
                );

                ui.add_space(14.0);
                ui.allocate_ui_with_layout(
                    vec2(right_w, 0.0),
                    Layout::top_down(Align::Min),
                    |ui| {
                        ui.set_min_width(right_w - 14.0);
                        ui.label(RichText::new("操作记录").size(11.5).color(MUTED));
                        ui.add_space(6.0);
                        for item in snap.log.iter().take(7) {
                            let color = match item.level {
                                Level::Good => GOOD,
                                Level::Warn => WARN,
                                Level::Bad => BAD,
                                Level::Info => MUTED,
                            };
                            ui.horizontal(|ui| {
                                let (dot, _) =
                                    ui.allocate_exact_size(vec2(5.0, 5.0), Sense::hover());
                                ui.painter().circle_filled(dot.center(), 2.0, color);
                                ui.label(
                                    RichText::new(&item.time).size(9.5).color(DIM).monospace(),
                                );
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(short(&item.text, 28))
                                            .size(10.0)
                                            .color(color),
                                    )
                                    .truncate(),
                                );
                            });
                        }
                    },
                );
            });
        });

        if let Some((kind, pid)) = action {
            if kind == 0 {
                self.tx.send(Cmd::Trim(pid)).ok();
            } else {
                self.tx.send(Cmd::Ignore(pid)).ok();
            }
        }
    }

    fn status(&mut self, ui: &mut egui::Ui, snap: &Snapshot) {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!("自身 {:.0} MB", snap.self_mb))
                    .size(10.0)
                    .color(DIM),
            );
            ui.label(RichText::new("·").size(10.0).color(LINE));
            ui.label(RichText::new("内存 1s / 进程 2s").size(10.0).color(DIM));
            ui.label(RichText::new("·").size(10.0).color(LINE));
            ui.label(
                RichText::new(if snap.cfg.auto { "自动 开" } else { "自动 关" })
                    .size(10.0)
                    .color(if snap.cfg.auto { GOOD } else { DIM }),
            );
            if !snap.ignored.is_empty() {
                ui.label(RichText::new("·").size(10.0).color(LINE));
                if ui
                    .add(
                        egui::Button::new(
                            RichText::new(format!("忽略 {} · 点击清除", snap.ignored.len()))
                                .size(10.0)
                                .color(DIM),
                        )
                        .fill(Color32::TRANSPARENT)
                        .rounding(4.0),
                    )
                    .on_hover_text("把忽略的进程重新纳入自动收缩")
                    .clicked()
                {
                    self.tx.send(Cmd::ClearIgnore).ok();
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(
                    RichText::new("本地运行 · 不上传任何数据")
                        .size(10.0)
                        .color(DIM),
                );
            });
        });
    }
}

fn stat_card(
    ui: &mut egui::Ui,
    w: f32,
    title: &str,
    value: &str,
    unit: &str,
    hint: &str,
    color: Color32,
) {
    let (rect, _) = ui.allocate_exact_size(vec2(w, 72.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 13.0, CARD);
    p.rect_stroke(rect, 13.0, Stroke::new(1.0_f32, LINE));
    p.rect_filled(
        Rect::from_min_size(
            pos2(rect.left(), rect.top() + 18.0),
            vec2(2.5, rect.height() - 36.0),
        ),
        1.5,
        color.gamma_multiply(0.85),
    );
    p.text(
        pos2(rect.left() + 14.0, rect.top() + 11.0),
        Align2::LEFT_TOP,
        title,
        FontId::proportional(10.5),
        MUTED,
    );
    p.text(
        pos2(rect.left() + 14.0, rect.top() + 27.0),
        Align2::LEFT_TOP,
        value,
        FontId::proportional(21.0),
        color,
    );
    if !unit.is_empty() {
        let w_val = p
            .layout_no_wrap(value.to_string(), FontId::proportional(21.0), color)
            .size()
            .x;
        p.text(
            pos2(rect.left() + 18.0 + w_val, rect.top() + 36.0),
            Align2::LEFT_TOP,
            unit,
            FontId::proportional(10.0),
            MUTED,
        );
    }
    p.text(
        pos2(rect.left() + 14.0, rect.bottom() - 10.0),
        Align2::LEFT_BOTTOM,
        hint,
        FontId::proportional(9.5),
        DIM,
    );
}

fn shown_rows(avail: f32) -> usize {
    (((avail - 75.0) / 29.0).floor() as i32).clamp(3, 12) as usize
}

/// 托盘事件/第二个实例：把隐藏的窗口直接叫回来
fn force_show(ctx: &egui::Context) {
    sys::show_main_window();
    ctx.request_repaint();
}

fn card_frame() -> Frame {
    Frame::none()
        .fill(CARD)
        .stroke(Stroke::new(1.0_f32, LINE))
        .rounding(13.0)
        .inner_margin(Margin {
            left: 14.0,
            right: 14.0,
            top: 11.0,
            bottom: 11.0,
        })
}

fn switch(ui: &mut egui::Ui, on: &mut bool) -> egui::Response {
    let (rect, mut resp) = ui.allocate_exact_size(vec2(40.0, 21.0), Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let t = ui.ctx().animate_bool_with_time(resp.id, *on, 0.12);
    let p = ui.painter();
    let bg = lerp_color(Color32::from_rgb(40, 46, 57), ACCENT, t);
    p.rect_filled(rect, 10.5, bg);
    let cx = rect.left() + 10.5 + (rect.width() - 21.0) * t;
    p.circle_filled(pos2(cx, rect.center().y), 7.5, Color32::from_rgb(245, 248, 255));
    resp
}

fn mini_slider(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    unit: &str,
    decimals: usize,
) -> bool {
    let mut changed = false;
    ui.label(RichText::new(label).size(10.0).color(DIM));
    changed |= ui
        .add(egui::Slider::new(value, range).show_value(false))
        .changed();
    let txt = if decimals > 0 {
        format!("{:.1}{}", value, unit)
    } else {
        format!("{:.0}{}", value, unit)
    };
    ui.label(RichText::new(txt).size(10.0).color(TEXT));
    ui.add_space(4.0);
    changed
}

fn spark(ui: &mut egui::Ui, data: &[f32]) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, 52.0), Sense::hover());
    let p = ui.painter_at(rect);
    if data.len() < 2 {
        return;
    }
    let step = rect.width() / (data.len().max(2) - 1) as f32;
    let n = data.len();
    let lo = data.iter().cloned().fold(f32::MAX, f32::min).max(0.0);
    let hi = data.iter().cloned().fold(0.0_f32, f32::max);
    let pad = ((hi - lo) * 0.35).max(2.5);
    let y_lo = (lo - pad).clamp(0.0, 99.0);
    let y_hi = (hi + pad).min(100.0).max(y_lo + 2.0);
    let mut pts = Vec::with_capacity(n);
    for (i, v) in data.iter().enumerate() {
        let x = rect.right() - (n - 1 - i) as f32 * step;
        let t = ((v - y_lo) / (y_hi - y_lo)).clamp(0.0, 1.0);
        pts.push(pos2(x, rect.bottom() - rect.height() * t));
    }
    let fill = ACCENT.gamma_multiply(0.15);
    let mut mesh = egui::Mesh::default();
    for pair in pts.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        let idx = mesh.vertices.len() as u32;
        mesh.colored_vertex(pos2(a.x, a.y), fill);
        mesh.colored_vertex(pos2(b.x, b.y), fill);
        mesh.colored_vertex(pos2(b.x, rect.bottom()), fill);
        mesh.colored_vertex(pos2(a.x, rect.bottom()), fill);
        mesh.add_triangle(idx, idx + 1, idx + 2);
        mesh.add_triangle(idx, idx + 2, idx + 3);
    }
    p.add(egui::Shape::mesh(mesh));
    for frac in [0.5f32] {
        let y = rect.bottom() - rect.height() * frac;
        p.line_segment(
            [pos2(rect.left(), y), pos2(rect.right(), y)],
            Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(80, 90, 105, 26)),
        );
    }
    p.add(egui::Shape::line(pts.clone(), Stroke::new(1.6_f32, ACCENT)));
    if let Some(last) = pts.last() {
        p.circle_filled(*last, 2.6, ACCENT);
    }
}

fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    Color32::from_rgb(
        (a.r() as f32 + (b.r() as f32 - a.r() as f32) * t) as u8,
        (a.g() as f32 + (b.g() as f32 - a.g() as f32) * t) as u8,
        (a.b() as f32 + (b.b() as f32 - a.b() as f32) * t) as u8,
    )
}

fn short(s: &str, n: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= n {
        s.to_string()
    } else {
        chars[..n - 1].iter().collect::<String>() + "…"
    }
}

fn setup_style(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    for path in [
        "C:/Windows/Fonts/msyh.ttc",
        "C:/Windows/Fonts/simhei.ttf",
        "C:/Windows/Fonts/Deng.ttf",
    ] {
        if let Ok(bytes) = std::fs::read(path) {
            fonts
                .font_data
                .insert("cjk".to_owned(), egui::FontData::from_owned(bytes));
            for fam in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
                fonts
                    .families
                    .entry(fam)
                    .or_default()
                    .insert(0, "cjk".to_owned());
            }
            break;
        }
    }
    ctx.set_fonts(fonts);

    let mut style = (*ctx.style()).clone();
    style.visuals = egui::Visuals::dark();
    style.visuals.panel_fill = BG0;
    style.visuals.window_fill = BG0;
    style.visuals.extreme_bg_color = BG1;
    style.visuals.faint_bg_color = Color32::from_rgb(16, 19, 24);
    style.visuals.widgets.noninteractive.bg_fill = CARD;
    style.visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, LINE);
    style.visuals.widgets.inactive.bg_fill = CARD2;
    style.visuals.widgets.inactive.weak_bg_fill = CARD2;
    style.visuals.widgets.hovered.bg_fill = Color32::from_rgb(38, 45, 57);
    style.visuals.widgets.hovered.weak_bg_fill = Color32::from_rgb(38, 45, 57);
    style.visuals.widgets.active.bg_fill = Color32::from_rgb(46, 54, 68);
    style.visuals.selection.bg_fill = ACCENT.gamma_multiply(0.45);
    style.visuals.override_text_color = Some(TEXT);
    style.spacing.item_spacing = vec2(8.0, 6.0);
    style.spacing.button_padding = vec2(8.0, 4.0);
    ctx.set_style(style);
}

fn icon_rgba() -> Vec<u8> {
    const S: usize = 32;
    let mut data = vec![0u8; S * S * 4];
    for y in 0..S {
        for x in 0..S {
            let cx = (x as f32 + 0.5) / S as f32 * 2.0 - 1.0;
            let cy = (y as f32 + 0.5) / S as f32 * 2.0 - 1.0;
            let d = (cx * cx + cy * cy).sqrt();
            if d > 0.97 {
                continue;
            }
            if cx.abs() > 0.72 && cy.abs() > 0.72 {
                continue; // 切掉四角
            }
            let i = (y * S + x) * 4;
            let t = y as f32 / (S as f32 - 1.0);
            let r = (74.0 + (46.0 - 74.0) * t) as u8;
            let g = (140.0 + (206.0 - 140.0) * t) as u8;
            let b = (255.0 + (196.0 - 255.0) * t) as u8;
            let bar = |cy0: f32, x1: f32| cy > cy0 - 0.13 && cy < cy0 + 0.13 && cx > -0.6 && cx < x1;
            let white = bar(-0.44, 0.52) || bar(0.0, 0.16) || bar(0.44, 0.34);
            if white {
                data[i] = 255;
                data[i + 1] = 255;
                data[i + 2] = 255;
            } else {
                data[i] = r;
                data[i + 1] = g;
                data[i + 2] = b;
            }
            data[i + 3] = 255;
        }
    }
    data
}

fn main() -> eframe::Result<()> {
    if sys::already_running() {
        return Ok(()); // 已有一个实例在托盘里，叫它出来即可
    }
    let (cmd_tx, cmd_rx) = mpsc::channel::<Cmd>();
    let (evt_tx, evt_rx) = mpsc::channel::<UiEvt>();
    let evt_tx_show = evt_tx.clone();
    let shared: Shared = Arc::new(Mutex::new(Arc::new(Snapshot::default())));
    let shared_engine = shared.clone();
    let ctx_slot: Arc<Mutex<Option<egui::Context>>> = Arc::new(Mutex::new(None));
    let ctx_slot_ev = ctx_slot.clone();

    let menu = Menu::new();
    let i_show = MenuItem::new("显示窗口", true, None);
    let i_trim = MenuItem::new("立即收缩", true, None);
    let i_auto = MenuItem::new("切换自动", true, None);
    let i_quit = MenuItem::new("退出", true, None);
    let _ = menu.append_items(&[&i_show, &i_trim, &i_auto, &i_quit]);

    let (id_show, id_trim, id_auto, id_quit) = (
        i_show.id().clone(),
        i_trim.id().clone(),
        i_auto.id().clone(),
        i_quit.id().clone(),
    );

    let rgba = icon_rgba();
    let tray = tray_icon::Icon::from_rgba(rgba.clone(), 32, 32)
        .ok()
        .and_then(|icon| {
            TrayIconBuilder::new()
                .with_menu(Box::new(menu))
                .with_tooltip("bgtrim · 后台内存管家")
                .with_icon(icon)
                .build()
                .ok()
        });

    {
        let evt_tx = evt_tx.clone();
        std::thread::Builder::new()
            .name("bgtrim-tray".into())
            .spawn(move || {
                let tray_rx = TrayIconEvent::receiver();
                let menu_rx = MenuEvent::receiver();
                loop {
                    let mut hit = false;
                    let mut show_req = false;
                    while let Ok(e) = tray_rx.try_recv() {
                        hit = true;
                        match e {
                            TrayIconEvent::DoubleClick { .. } => {
                                show_req = true;
                                let _ = evt_tx.send(UiEvt::Show);
                            }
                            TrayIconEvent::Click {
                                button: MouseButton::Left,
                                button_state: MouseButtonState::Up,
                                ..
                            } => {
                                show_req = true;
                                let _ = evt_tx.send(UiEvt::Show);
                            }
                            _ => {}
                        }
                    }
                    while let Ok(e) = menu_rx.try_recv() {
                        hit = true;
                        if e.id == id_show {
                            show_req = true;
                            let _ = evt_tx.send(UiEvt::Show);
                        } else if e.id == id_trim {
                            let _ = evt_tx.send(UiEvt::Trim);
                        } else if e.id == id_auto {
                            let _ = evt_tx.send(UiEvt::ToggleAuto);
                        } else if e.id == id_quit {
                            let _ = evt_tx.send(UiEvt::Quit);
                        }
                    }
                    if hit {
                        if let Ok(guard) = ctx_slot_ev.lock() {
                            if let Some(c) = guard.as_ref() {
                                if show_req {
                                    force_show(c);
                                } else {
                                    c.request_repaint();
                                }
                            }
                        }
                    }
                    std::thread::sleep(Duration::from_millis(90));
                }
            })
            .ok();
    }

    let options = eframe::NativeOptions {
        multisampling: 0,
        vsync: true,
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1120.0, 690.0])
            .with_min_inner_size([980.0, 650.0])
            .with_title("bgtrim · 后台内存管家")
            .with_icon(egui::IconData {
                rgba,
                width: 32,
                height: 32,
            }),
        ..Default::default()
    };

    eframe::run_native(
        "bgtrim",
        options,
        Box::new(move |cc| {
            if let Ok(mut slot) = ctx_slot.lock() {
                *slot = Some(cc.egui_ctx.clone());
            }
            let ctx = cc.egui_ctx.clone();
            engine::spawn(
                cmd_rx,
                shared_engine,
                Arc::new(move || ctx.request_repaint()),
            );
            {
                let evt_tx = evt_tx_show.clone();
                let ctx = cc.egui_ctx.clone();
                sys::spawn_show_watcher(Arc::new(move || {
                    let _ = evt_tx.send(UiEvt::Show);
                    force_show(&ctx);
                }));
            }
            Ok(Box::new(App::new(cc, shared, cmd_tx, evt_rx, tray)))
        }),
    )
}
