//! Tag filter: a "Tags" button with a searchable list, the picked tags as chips, and the most used tags as shortcuts.
//! Used for media and (in teal, without '#') for games. Made for hundreds of tags: the bar stays one line.

use super::*;

pub(super) struct TagFilter {
    pub inc: BTreeSet<String>,
    pub exc: BTreeSet<String>,
    /// Must have all included tags, else any.
    pub all: bool,
    pub game: bool,
    query: String,
}

/// A tag in the list.
#[derive(Debug, PartialEq)]
pub(super) struct Facet {
    pub tag: String,
    /// Albums and media (or games) with this tag.
    pub total: usize,
    /// How many of them are left with the current filter.
    pub now: usize,
}

/// Tags matching typed text: those starting with it first.
pub(super) fn search_tags<'a>(tags: impl Iterator<Item = &'a String>, text: &str) -> Vec<&'a String> {
    let q = normalize_tag(text).unwrap_or_default();
    let (mut first, rest): (Vec<_>, Vec<_>) = tags.filter(|t| t.contains(&q)).partition(|t| t.starts_with(&q));
    first.extend(rest);
    first
}

const ROW: f32 = 30.0;
const EXC_FILL: Color32 = Color32::from_rgb(78, 32, 40);
const EXC_TEXT: Color32 = Color32::from_rgb(255, 150, 160);

impl TagFilter {
    pub fn new(all: bool, game: bool) -> Self {
        Self { inc: BTreeSet::new(), exc: BTreeSet::new(), all, game, query: String::new() }
    }

    pub fn active(&self) -> bool {
        !self.inc.is_empty() || !self.exc.is_empty()
    }

    pub fn clear(&mut self) {
        self.inc.clear();
        self.exc.clear();
    }

    /// Forget tags that are gone.
    pub fn retain(&mut self, known: impl Fn(&String) -> bool) {
        self.inc.retain(&known);
        self.exc.retain(&known);
    }

    /// No excluded tag, and all (or any) included tags.
    pub fn matches(&self, tags: &[String]) -> bool {
        if self.exc.iter().any(|t| tags.contains(t)) {
            return false;
        }
        self.inc.is_empty() || if self.all { self.inc.iter().all(|t| tags.contains(t)) } else { self.inc.iter().any(|t| tags.contains(t)) }
    }

    /// Every tag with its counts, most used first. `sets`: the tags of each album, photo, game…
    pub fn facets<'a>(&self, sets: impl Iterator<Item = &'a [String]>) -> Vec<Facet> {
        let mut n: HashMap<&str, (usize, usize)> = HashMap::new();
        for tags in sets {
            // "Any": another tag adds results, so only exclusions count.
            let left = if self.all { self.matches(tags) } else { !self.exc.iter().any(|t| tags.contains(t)) };
            for t in tags {
                let c = n.entry(t).or_default();
                c.0 += 1;
                c.1 += left as usize;
            }
        }
        let mut out: Vec<Facet> = n.into_iter().map(|(t, (total, now))| Facet { tag: t.to_string(), total, now }).collect();
        out.sort_by(|a, b| b.total.cmp(&a.total).then_with(|| a.tag.cmp(&b.tag)));
        out
    }

    fn toggle(&mut self, tag: &str, exclude: bool) {
        let (on, off) = if exclude { (&mut self.exc, &mut self.inc) } else { (&mut self.inc, &mut self.exc) };
        off.remove(tag);
        if !on.remove(tag) {
            on.insert(tag.to_string());
        }
    }

    fn label(&self, tag: &str) -> String {
        if self.game { tag.to_string() } else { format!("#{tag}") }
    }

    /// (picked fill, soft fill, soft text, corner radius)
    fn colors(&self) -> (Color32, Color32, Color32, f32) {
        if self.game { (GAME, GAME_SOFT, GAME_TEXT, 5.0) } else { (ACCENT, ACCENT_SOFT, Color32::from_rgb(170, 195, 255), 14.0) }
    }

    /// The bar. `text`: the page's search text; tags matching it are offered, and picking one replaces it.
    /// Returns true when the filter changed.
    pub fn ui(&mut self, ui: &mut egui::Ui, facets: &[Facet], text: &mut String) -> bool {
        let mut changed = false;
        let (on, soft, soft_text, radius) = self.colors();
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let n = self.inc.len() + self.exc.len();
            let title = if n == 0 { "Tags  ▾".to_string() } else { format!("Tags  {n}  ▾") };
            let id = ui.make_persistent_id(("tags", self.game));
            let button = ui.button(title);
            if button.clicked() {
                self.query.clear();
                ui.memory_mut(|m| m.toggle_popup(id));
            }
            let just_opened = button.clicked();
            egui::popup::popup_below_widget(ui, id, &button, egui::PopupCloseBehavior::CloseOnClickOutside, |ui| {
                changed |= self.ui_list(ui, facets, just_opened);
            });

            let button = |text: String, fill, color| {
                egui::Button::new(RichText::new(text).size(13.0).color(color)).fill(fill).corner_radius(radius).min_size(vec2(0.0, 26.0))
            };
            let picked: Vec<(String, bool)> = self.inc.iter().map(|t| (t.clone(), false)).chain(self.exc.iter().map(|t| (t.clone(), true))).collect();
            for (t, exclude) in picked {
                let name = truncate(&self.label(&t), 32);
                let b = if exclude {
                    button(format!("not {name}  {}", icon::CLOSE), EXC_FILL, EXC_TEXT)
                } else {
                    button(format!("{name}  {}", icon::CLOSE), on, Color32::WHITE)
                };
                let r = ui.add(b).on_hover_text("Click: remove   ·   Right-click: switch between has / not");
                if r.clicked() || r.secondary_clicked() {
                    self.toggle(&t, exclude != r.secondary_clicked());
                    changed = true;
                }
            }
            if self.inc.len() >= 2 {
                let opts = [(true, "All".to_string()), (false, "Any".to_string())];
                if let Some(all) = segmented(ui, self.all, &opts) {
                    self.all = all;
                    changed = true;
                }
            }
            if self.active() && ui.add(link("Clear")).clicked() {
                self.clear();
                changed = true;
            }

            // Shortcuts, only as many as fit on this line.
            let free = |f: &&Facet| f.now > 0 && !self.inc.contains(&f.tag) && !self.exc.contains(&f.tag);
            let typed = normalize_tag(text);
            let found: Vec<&Facet> = typed.iter().flat_map(|q| facets.iter().filter(move |f| f.tag.contains(q.as_str()))).filter(free).collect();
            let from_text = !found.is_empty();
            let offer: Vec<&Facet> = if from_text { found } else { facets.iter().filter(free).collect() };
            let mut pick = None;
            for f in offer.into_iter().take(12) {
                let name = truncate(&self.label(&f.tag), 24);
                let w = ui.painter().layout_no_wrap(name.clone(), FontId::proportional(13.0), soft_text).size().x + 2.0 * ui.spacing().button_padding.x;
                if w + 6.0 > ui.available_rect_before_wrap().width() {
                    break;
                }
                let r = ui.add(button(name, soft, soft_text)).on_hover_text(format!("{} with this tag   ·   Right-click: exclude", f.now));
                if r.clicked() || r.secondary_clicked() {
                    pick = Some((f.tag.clone(), r.secondary_clicked()));
                }
            }
            if let Some((t, exclude)) = pick {
                self.toggle(&t, exclude);
                if from_text {
                    text.clear();
                }
                changed = true;
            }
        });
        changed
    }

    /// The popup: search, then every tag with its count.
    fn ui_list(&mut self, ui: &mut egui::Ui, facets: &[Facet], just_opened: bool) -> bool {
        let mut changed = false;
        ui.set_width(320.0);
        let r = ui.add(egui::TextEdit::singleline(&mut self.query).hint_text(format!("{}  Search {} tags", icon::SEARCH, facets.len())).margin(Margin::symmetric(10, 6)));
        if just_opened {
            r.request_focus();
        }
        let rows: Vec<&Facet> = {
            let by_tag: HashMap<&String, &Facet> = facets.iter().map(|f| (&f.tag, f)).collect();
            // Tags that would leave nothing go last.
            let (mut useful, dead): (Vec<&Facet>, Vec<&Facet>) = search_tags(facets.iter().map(|f| &f.tag), &self.query)
                .into_iter()
                .map(|t| by_tag[t])
                .partition(|f| f.now > 0 || self.inc.contains(&f.tag) || self.exc.contains(&f.tag));
            useful.extend(dead);
            useful
        };
        if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
            if let Some(f) = rows.first().filter(|_| !self.query.trim().is_empty()) {
                self.toggle(&f.tag, false);
                self.query.clear();
                changed = true;
            }
            r.request_focus();
        }
        // Only close the list; the page behind also listens for Esc.
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape)) {
            ui.memory_mut(|m| m.close_popup());
        }
        if rows.is_empty() {
            ui.label(RichText::new("No tag matches.").color(MUTED));
        }
        ui.spacing_mut().item_spacing.y = 0.0;
        egui::ScrollArea::vertical().max_height(ROW * 11.5).show_rows(ui, ROW, rows.len(), |ui, range| {
            for f in &rows[range] {
                if let Some(exclude) = self.ui_row(ui, f) {
                    self.toggle(&f.tag, exclude);
                    changed = true;
                }
            }
        });
        changed
    }

    /// Some(exclude) when clicked.
    fn ui_row(&self, ui: &mut egui::Ui, f: &Facet) -> Option<bool> {
        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::click());
        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
        let (inc, exc) = (self.inc.contains(&f.tag), self.exc.contains(&f.tag));
        let ex_rect = Rect::from_min_max(pos2(rect.right() - 118.0, rect.top()), pos2(rect.right() - 54.0, rect.bottom()));
        let hover = ui.rect_contains_pointer(rect);
        let over_ex = ui.rect_contains_pointer(ex_rect);
        let p = ui.painter();
        if hover {
            p.rect_filled(rect, 6.0, SURFACE3);
        }
        let mark = Rect::from_center_size(pos2(rect.left() + 17.0, rect.center().y), vec2(17.0, 17.0));
        if inc || exc {
            p.rect_filled(mark, 4.0, if inc { self.colors().0 } else { Color32::from_rgb(196, 64, 78) });
            p.text(mark.center(), Align2::CENTER_CENTER, if inc { icon::CHECK } else { "–" }, FontId::proportional(13.0), Color32::WHITE);
        } else {
            p.rect_stroke(mark, 4.0, Stroke::new(1.5_f32, MUTED), egui::StrokeKind::Inside);
        }
        let dead = f.now == 0 && !inc && !exc;
        let color = if exc { EXC_TEXT } else if dead { MUTED } else { TEXT };
        p.text(pos2(rect.left() + 36.0, rect.center().y), Align2::LEFT_CENTER, truncate(&self.label(&f.tag), 24), FontId::proportional(14.0), color);
        let count = if exc { f.total } else { f.now };
        p.text(pos2(rect.right() - 12.0, rect.center().y), Align2::RIGHT_CENTER, count.to_string(), FontId::proportional(12.5), MUTED);
        if hover && !exc {
            p.text(ex_rect.center(), Align2::CENTER_CENTER, "Exclude", FontId::proportional(12.5), if over_ex { DANGER } else { MUTED });
        }
        if resp.secondary_clicked() {
            Some(true)
        } else if resp.clicked() {
            // On an excluded tag any click takes it off.
            Some(exc || over_ex)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_follow_the_filter() {
        let sets: Vec<Vec<String>> = [&["beach", "sun"][..], &["beach"], &["city"], &["city", "sun", "night"]].iter().map(|s| s.iter().map(|t| t.to_string()).collect()).collect();
        let run = |f: &TagFilter| -> Vec<(String, usize, usize)> { f.facets(sets.iter().map(Vec::as_slice)).into_iter().map(|f| (f.tag, f.total, f.now)).collect() };
        let row = |t: &str, total, now| (t.to_string(), total, now);
        let mut f = TagFilter::new(true, false);
        assert_eq!(run(&f), [row("beach", 2, 2), row("city", 2, 2), row("sun", 2, 2), row("night", 1, 1)]);
        f.toggle("beach", false);
        assert_eq!(run(&f), [row("beach", 2, 2), row("city", 2, 0), row("sun", 2, 1), row("night", 1, 0)]);
        f.all = false;
        assert_eq!(run(&f)[1], row("city", 2, 2), "any: more tags, more results");
        f.toggle("beach", true); // from "has" to "not"
        assert!(f.inc.is_empty() && f.exc.contains("beach"));
        assert_eq!(run(&f)[2], row("sun", 2, 1));
        f.toggle("beach", true);
        assert!(!f.active());

        let tags: Vec<String> = ["sea beach", "bea", "beach", "city"].map(String::from).to_vec();
        assert_eq!(search_tags(tags.iter(), "#Bea"), ["bea", "beach", "sea beach"]);
    }
}
