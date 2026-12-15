use super::*;

#[derive(Clone, Copy)]
enum Target {
    Agent(usize),
    Pr(usize),
    Job(usize),
    Rule(usize),
    Chart,
}

struct ResultRow {
    title: String,
    detail: String,
    icon: Icon,
    target: Target,
}

impl Desk {
    fn results(&self, m: Menu) -> Vec<ResultRow> {
        let mut rows = Vec::new();
        let query = self.query.trim().to_lowercase();
        let mut add = |title: &str, detail: &str, terms: &str, icon: Icon, target: Target| {
            if query.is_empty()
                || [title, detail, terms]
                    .iter()
                    .any(|s| s.to_lowercase().contains(&query))
            {
                rows.push(ResultRow {
                    title: title.into(),
                    detail: detail.into(),
                    icon,
                    target,
                });
            }
        };
        if matches!(m, Menu::Search | Menu::Agents | Menu::Attention) {
            for (n, a) in AGENTS.iter().enumerate() {
                if m == Menu::Attention && self.status(n) != "Review" {
                    continue;
                }
                let mut terms = format!("{} {}", a.task, a.reply);
                for message in &self.sessions[n].messages {
                    terms.push(' ');
                    terms.push_str(message);
                }
                add(
                    a.name,
                    &format!("{}  /  {}  /  {}", a.project, a.model, self.status(n)),
                    &terms,
                    Icon::Folder,
                    Target::Agent(n),
                );
            }
        }
        if m == Menu::Search {
            add(
                "Feed latency · p95",
                "Artifact  /  scape",
                "control canary chart",
                Icon::Chart,
                Target::Chart,
            );
            for (n, a) in AGENTS.iter().enumerate() {
                add(
                    a.change,
                    &format!("PR {}  /  {}", a.pr, a.branch),
                    a.file,
                    Icon::Pr,
                    Target::Pr(n),
                );
            }
        }
        if matches!(m, Menu::Jobs | Menu::Search) {
            for (i, &(command, state, n, _)) in JOBS.iter().enumerate() {
                add(
                    command,
                    &format!("{}  /  {}", AGENTS[n].name, state),
                    "job terminal",
                    Icon::Jobs,
                    Target::Job(i),
                );
            }
        }
        if matches!(m, Menu::Rules | Menu::Search) {
            for (i, &(name, when)) in RULES.iter().enumerate() {
                add(name, when, "automation", Icon::Timer, Target::Rule(i));
            }
        }
        rows
    }

    fn activate(&mut self, choice: Target) {
        match choice {
            Target::Agent(n) => self.select(n),
            Target::Pr(n) => {
                self.select(n);
                self.zoom = Some(Pane::Review);
            }
            Target::Job(i) => {
                self.select(JOBS[i].2);
                self.job = Some(i);
                self.zoom = Some(Pane::Shell);
            }
            Target::Rule(i) if self.menu == Some(Menu::Search) => {
                self.open(Menu::Rules);
                self.selection = i;
            }
            Target::Rule(i) => self.rules[i] = !self.rules[i],
            Target::Chart => {
                self.select(0);
                self.open(Menu::Artifact);
            }
        }
    }

    pub(super) fn overlay(&mut self, ui: &mut Ui, r: Rect, m: Menu) {
        let t = self.ink;
        let search = matches!(m, Menu::Search | Menu::Agents);
        let title = match m {
            Menu::Search => "Search everything",
            Menu::Agents => "Workspace agents",
            Menu::Attention => "Needs attention",
            Menu::Jobs => "Jobs",
            Menu::Rules => "Automations",
            Menu::Keys => "Keyboard shortcuts",
            Menu::Artifact => "Edge cache rollout   /   Artifact",
        };
        let size = match m {
            Menu::Artifact => vec2(830., 510.),
            Menu::Search | Menu::Agents => vec2(615., 525.),
            Menu::Keys => vec2(470., 460.),
            Menu::Jobs => vec2(565., 307.),
            Menu::Rules => vec2(545., 251.),
            Menu::Attention => vec2(520., 200.),
        };
        let card = Rect::from_center_size(r.center() - vec2(0., 35.), size);
        fill(ui, r, 0, Color32::from_black_alpha(138));
        if ui.input(|i| {
            i.pointer.any_click() && i.pointer.interact_pos().is_some_and(|p| !card.contains(p))
        }) {
            self.menu = None;
            return;
        }
        let ui = &mut child(ui, card, "overlay");
        fill(ui, card, 12, t.bg);
        border(ui, card, 12, t.line);
        let x = card.left() + 20.;
        let end = card.right() - 20.;
        let mut y = card.top() + 28.;
        text(ui, x, y, title, strong(16.), t.text);
        if icon_button(ui, end - 8., y, Icon::Close, "Close  ·  Esc", t) {
            self.menu = None;
        }
        y += 28.;
        hline(ui, card.left(), y, card.width(), t.line);
        if m == Menu::Artifact {
            let plot = Rect::from_min_max(pos2(x, y + 18.), card.right_bottom() - vec2(20., 20.));
            if crate::panes::chart(ui, plot, t, false, true) {
                self.menu = None;
            }
            return;
        }
        if m == Menu::Keys {
            y += 28.;
            for &(name, key) in KEYS {
                text(ui, x, y, name, sans(13.), t.sub);
                right(
                    ui,
                    end,
                    y,
                    &format!("{} {key}", modifier()),
                    mono(12.),
                    t.text,
                );
                y += 35.;
            }
            return;
        }
        if search {
            icon(ui, x + 7., y + 26., Icon::Search, t.dim);
            let search = ui.put(
                rect(x + 24., y + 13., end - x - 24., 26.),
                TextEdit::singleline(&mut self.query)
                    .id_salt("search")
                    .frame(false)
                    .font(sans(15.))
                    .hint_text("Search agents, messages, PRs and jobs…"),
            );
            search.request_focus();
            if search.changed() {
                self.selection = 0;
            }
            y += 52.;
            hline(ui, card.left(), y, card.width(), t.line);
        }
        let rows = self.results(m);
        if rows.is_empty() {
            center(
                ui,
                card.center().x,
                y + 53.,
                if m == Menu::Attention {
                    "All caught up"
                } else {
                    "No matches"
                },
                sans(14.),
                t.sub,
            );
            return;
        }
        let (up, down, enter) = ui.input(|i| {
            (
                i.key_pressed(Key::ArrowUp),
                i.key_pressed(Key::ArrowDown),
                i.key_pressed(Key::Enter),
            )
        });
        if up {
            self.selection = self.selection.saturating_sub(1);
        }
        if down {
            self.selection = (self.selection + 1).min(rows.len() - 1);
        }
        let area = rect(x - 10., y + 9., end - x + 20., card.bottom() - y - 18.);
        let mut viewport = child(ui, area, ("results", m as u8));
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(&mut viewport, |ui| {
                let start = ui.cursor().min.y;
                for (index, row) in rows.iter().enumerate() {
                    let r = rect(area.left(), start + index as f32 * 56., area.width(), 54.);
                    let y = r.center().y;
                    let b = hit(ui, r);
                    if self.selection == index {
                        fill(ui, r, 7, t.wash);
                        if up || down {
                            ui.scroll_to_rect(r, None);
                        }
                    } else if b.hovered() {
                        fill(ui, r, 7, t.inset);
                    }
                    icon(ui, x + 11., y, row.icon, t.sub);
                    text(ui, x + 35., y - 9., &row.title, strong(13.5), t.text);
                    text(ui, x + 35., y + 10., &row.detail, sans(12.), t.dim);
                    if let Target::Rule(i) = row.target {
                        let on = self.rules[i];
                        fill(
                            ui,
                            rect(end - 39., y - 9., 35., 18.),
                            9,
                            if on { t.accent } else { t.dim },
                        );
                        dot(ui, end - if on { 13. } else { 30. }, y, 6., t.on);
                    } else {
                        icon(ui, end - 13., y, Icon::Next, t.dim);
                    }
                    if b.clicked() || (self.selection == index && enter) {
                        self.activate(row.target);
                    }
                }
                ui.allocate_space(vec2(1., rows.len() as f32 * 56.));
            });
    }
}
