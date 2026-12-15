use super::*;

impl Desk {
    pub(super) fn shell(&mut self, ui: &mut Ui, r: Rect) {
        let a = &AGENTS[self.agent];
        let t = STUDIO;
        let (head, body) = r.split_top_bottom_at_y(r.top() + 40.);
        let y = head.center().y;
        let x = r.left() + 21.;
        fill(ui, r, 0, TERM);
        icon(ui, x + 6., y, Icon::Terminal, t.accent);
        text(
            ui,
            x + 26.,
            y,
            if self.job.is_some() {
                "Job log"
            } else {
                "Terminal"
            },
            strong(13.),
            t.text,
        );
        if let Some(i) = self.job {
            text(ui, x + 100., y, JOBS[i].1, mono(11.5), t.green);
            if icon_button(ui, r.right() - 67., y, Icon::Close, "Return to shell", t) {
                self.job = None;
            }
        } else {
            text(ui, x + 100., y, "zsh", mono(11.5), t.dim);
            right(
                ui,
                r.right() - 55.,
                y,
                &format!("dev-west  /  ~/{}", a.project),
                mono(11.5),
                t.dim,
            );
        }
        self.zoom_button(ui, head, Pane::Shell, t);
        hline(ui, r.left(), head.bottom() - 1., r.width(), t.line);
        let mut viewport = child(ui, body, ("shell", self.agent));
        if let Some(i) = self.job {
            let (command, _, _, log) = JOBS[i];
            text(
                ui,
                x,
                body.top() + 24.,
                &format!("$ {command}"),
                mono(13.),
                t.accent,
            );
            for (n, row) in log.lines().enumerate() {
                text(
                    ui,
                    x,
                    body.top() + 53. + n as f32 * 23.,
                    row,
                    mono(13.),
                    t.sub,
                );
            }
            return;
        }
        let session = &mut self.sessions[self.agent];
        let font = if r.width() < 445. { 11.5 } else { 12.8 };
        let step = if body.height() < 229. { 20. } else { 23. };
        let focus = &mut self.focus;
        ScrollArea::vertical()
            .stick_to_bottom(true)
            .auto_shrink([false, false])
            .show(&mut viewport, |ui| {
                let start = ui.cursor().min.y;
                let mut y = start + 23.;
                let prompt = |y: f32| {
                    let project = text(ui, x, y, a.project, mono(font), t.accent);
                    text(ui, project.right() + 8., y, "$", mono(font), t.violet).right() + 9.
                };
                if !session.cleared {
                    text(
                        ui,
                        prompt(y),
                        y,
                        &format!("cargo test {}", a.test),
                        mono(font),
                        t.text,
                    );
                    y += step;
                    text(ui, x, y, "   Finished", mono(font), t.green);
                    text(
                        ui,
                        x + font * 7.3,
                        y,
                        "test profile in 0.72s",
                        mono(font),
                        t.sub,
                    );
                    y += step;
                    text(ui, x, y, "running 12 tests", mono(font), t.sub);
                    y += step;
                    let ok = text(ui, x, y, "test result: ", mono(font), t.sub);
                    let ok = text(ui, ok.right(), y, "ok.", mono(font), t.green);
                    text(ui, ok.right(), y, " 12 passed; 0 failed", mono(font), t.sub);
                    y += step * 1.45;
                    text(ui, prompt(y), y, "git status -sb", mono(font), t.text);
                    y += step;
                    text(ui, x, y, &format!("## {}", a.branch), mono(font), t.violet);
                    y += step * 1.4;
                    if body.height() > 270. {
                        text(ui, prompt(y), y, "git log -1 --oneline", mono(font), t.text);
                        y += step;
                        let hash = text(ui, x, y, "42a81bc", mono(font), t.amber);
                        text(ui, hash.right() + 9., y, a.change, mono(font), t.sub);
                        y += step * 1.4;
                    }
                }
                for row in &session.history {
                    let color = if row.starts_with('$') {
                        t.accent
                    } else {
                        t.sub
                    };
                    y = paragraph(
                        ui,
                        x,
                        y - step / 2.,
                        body.width() - 40.,
                        row,
                        mono(font),
                        color,
                    ) + step / 2.
                        + 2.;
                }
                let left = prompt(y);
                let entry = ui.put(
                    rect(left, y - 11., r.right() - left - 20., 22.),
                    TextEdit::singleline(&mut session.command)
                        .id_salt(("cmd", self.agent))
                        .font(mono(font))
                        .text_color(t.text)
                        .frame(false),
                );
                if *focus == Some(Pane::Shell) {
                    entry.request_focus();
                    *focus = None;
                }
                if !entry.has_focus() && session.command.is_empty() {
                    fill(ui, rect(left, y - 7., 7., 15.), 1, t.sub);
                }
                if entry.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    session.run(a);
                    entry.request_focus();
                }
                ui.allocate_space(vec2(1., 16.));
            });
    }
}
