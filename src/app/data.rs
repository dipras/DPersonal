//! Session data: reload, album/tag filtering, album operations.

use super::*;

impl App {
    // ------------------------------------------------------------ session & data

    pub(super) fn enter_gallery(&mut self) {
        self.screen = Screen::Gallery;
        self.place = Place::Albums;
        self.set_msg("", false);
        self.reload_items();
    }

    /// Lock the private vault and go back to the public library.
    pub(super) fn lock_now(&mut self, ctx: &egui::Context, message: &str) {
        self.close_viewer(ctx);
        self.shared.lock();
        self.games.clear();
        self.textures.clear();
        self.pending.clear();
        self.failed.clear();
        self.switch_space(false);
        if !message.is_empty() {
            self.toast(message);
        }
    }

    /// Album of an item, treating unknown album ids as Unsorted.
    pub(super) fn album_of<'a>(ids: &HashSet<String>, it: &'a Item) -> Option<&'a str> {
        it.album.as_deref().filter(|a| ids.contains(*a))
    }

    pub(super) fn reload_items(&mut self) {
        let Some(sess) = self.shared.session() else { return };
        self.index_version = self.shared.index_version.load(Ordering::SeqCst);
        let (mut items, albums, mut games) = {
            let idx = sess.index.lock().unwrap();
            (idx.items.clone(), idx.albums.clone(), idx.games.clone())
        };
        games.sort_by(|a, b| b.last_played.cmp(&a.last_played).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
        let game_tags: BTreeSet<String> = games.iter().flat_map(|g| g.tags.iter().cloned()).collect();
        self.game_tag_inc.retain(|t| game_tags.contains(t));
        self.game_tag_exc.retain(|t| game_tags.contains(t));
        self.game_tags = game_tags.into_iter().collect();
        self.games = games;
        items.sort_by(|a, b| b.added.cmp(&a.added).then_with(|| a.name.cmp(&b.name)));
        let ids: HashSet<String> = albums.iter().map(|a| a.id.clone()).collect();

        let mut cards: HashMap<Option<String>, AlbumCard> = albums
            .iter()
            .map(|a| {
                (Some(a.id.clone()), AlbumCard {
                    id: Some(a.id.clone()),
                    name: a.name.clone(),
                    tags: a.tags.clone(),
                    photos: 0,
                    videos: 0,
                    cover: None,
                    latest: a.created,
                })
            })
            .collect();
        cards.insert(None, AlbumCard {
            id: None,
            name: "Unsorted".into(),
            tags: Vec::new(),
            photos: 0,
            videos: 0,
            cover: None,
            latest: 0,
        });
        for it in &items {
            let key = Self::album_of(&ids, it).map(str::to_string);
            let c = cards.get_mut(&key).unwrap();
            match it.kind {
                Kind::Image => c.photos += 1,
                Kind::Video => c.videos += 1,
            }
            c.latest = c.latest.max(it.added);
            if c.cover.is_none() {
                c.cover = it.thumb.clone(); // newest item with a thumbnail
            }
        }
        for a in &albums {
            if let Some(t) = a.cover.as_ref().and_then(|cid| items.iter().find(|it| &it.id == cid)).and_then(|it| it.thumb.clone()) {
                cards.get_mut(&Some(a.id.clone())).unwrap().cover = Some(t);
            }
        }
        let unsorted = cards.remove(&None).unwrap();
        let mut list: Vec<AlbumCard> = cards.into_values().collect();
        list.sort_by(|a, b| b.latest.cmp(&a.latest).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
        if unsorted.photos + unsorted.videos > 0 {
            list.insert(0, unsorted);
        }

        // One shared tag list: album tags + tags of Unsorted media.
        let unsorted_tags: BTreeSet<String> =
            items.iter().filter(|it| Self::album_of(&ids, it).is_none()).flat_map(|it| it.tags.iter().cloned()).collect();
        let tags: Vec<String> =
            albums.iter().flat_map(|a| a.tags.iter().cloned()).chain(unsorted_tags.iter().cloned()).collect::<BTreeSet<_>>().into_iter().collect();
        self.tag_inc.retain(|t| tags.contains(t));
        self.tag_exc.retain(|t| tags.contains(t));
        self.all_tags = tags;
        self.unsorted_tags = unsorted_tags.into_iter().collect();

        self.items = items;
        self.albums = albums;
        self.album_ids = ids;
        self.cards = list;
        if let Place::Album(Some(id)) = &self.place {
            if !self.album_ids.contains(id) {
                self.place = Place::Albums;
            }
        }
        self.recompute_cards();
        self.recompute_view();
        // Keep only selected items that are still visible.
        let in_view: HashSet<&String> = self.view.iter().map(|&i| &self.items[i].id).collect();
        self.selected.retain(|id| in_view.contains(id));
        if let Some(v) = &mut self.viewer {
            if let Some(it) = self.items.iter().find(|it| it.id == v.item.id) {
                v.item = it.clone();
            }
            if let Some(p) = self.view.iter().position(|&i| self.items[i].id == v.item.id) {
                v.pos = p;
            }
        }
    }

    pub(super) fn recompute_cards(&mut self) {
        let q = self.album_query.trim().to_lowercase();
        self.card_view = self
            .cards
            .iter()
            .enumerate()
            // While filtering by tag, Unsorted media is listed on its own instead of as a card.
            .filter(|(_, c)| !self.filter_active() || c.id.is_some())
            .filter(|(_, c)| self.tag_match(&c.tags))
            .filter(|(_, c)| q.is_empty() || c.name.to_lowercase().contains(&q) || c.tags.iter().any(|t| t.contains(&q)))
            .map(|(i, _)| i)
            .collect();
    }

    pub(super) fn filter_active(&self) -> bool {
        !self.tag_inc.is_empty() || !self.tag_exc.is_empty()
    }

    /// Tag filter: no excluded tag, and all (or any) included tags.
    pub(super) fn tag_match(&self, tags: &[String]) -> bool {
        if self.tag_exc.iter().any(|t| tags.contains(t)) {
            return false;
        }
        if self.tag_inc.is_empty() {
            return true;
        }
        if self.match_all {
            self.tag_inc.iter().all(|t| tags.contains(t))
        } else {
            self.tag_inc.iter().any(|t| tags.contains(t))
        }
    }

    pub(super) fn refilter(&mut self) {
        self.recompute_cards();
        self.recompute_view();
    }

    pub(super) fn recompute_view(&mut self) {
        let current = match &self.place {
            Place::Album(current) => current.clone(),
            Place::Games => {
                self.view.clear();
                return;
            }
            Place::Albums => {
                // Home: Unsorted media matching the tag filter.
                let q = self.album_query.trim().to_lowercase();
                self.view = if self.filter_active() {
                    self.items
                        .iter()
                        .enumerate()
                        .filter(|(_, it)| Self::album_of(&self.album_ids, it).is_none())
                        .filter(|(_, it)| self.tag_match(&it.tags))
                        .filter(|(_, it)| q.is_empty() || it.name.to_lowercase().contains(&q))
                        .map(|(i, _)| i)
                        .collect()
                } else {
                    Vec::new()
                };
                return;
            }
        };
        let unsorted = current.is_none();
        let q = self.query.to_lowercase();
        let mut counts = (0, 0);
        let mut view = Vec::new();
        for (i, it) in self.items.iter().enumerate() {
            if Self::album_of(&self.album_ids, it) != current.as_deref() {
                continue;
            }
            match it.kind {
                Kind::Image => counts.0 += 1,
                Kind::Video => counts.1 += 1,
            }
            let kind_ok = match self.filter {
                Filter::All => true,
                Filter::Image => it.kind == Kind::Image,
                Filter::Video => it.kind == Kind::Video,
            };
            let tags_ok = !unsorted || self.tag_match(&it.tags);
            if kind_ok && tags_ok && (q.is_empty() || it.name.to_lowercase().contains(&q)) {
                view.push(i);
            }
        }
        self.view = view;
        self.counts = counts;
    }

    pub(super) fn open_album(&mut self, id: Option<String>) {
        self.place = Place::Album(id);
        self.filter = Filter::All;
        self.query.clear();
        self.selected.clear();
        self.anchor = None;
        self.tag_input.clear();
        self.recompute_view();
    }

    pub(super) fn go_home(&mut self) {
        self.place = Place::Albums;
        self.selected.clear();
        self.anchor = None;
        self.recompute_view();
    }

    pub(super) fn current_album(&self) -> Option<&Album> {
        match &self.place {
            Place::Album(Some(id)) => self.albums.iter().find(|a| &a.id == id),
            _ => None,
        }
    }

    // ------------------------------------------------------------ album operations

    /// Run a session operation; on success reload, on failure show a toast.
    pub(super) fn op(&mut self, f: impl FnOnce(&Session) -> anyhow::Result<()>) -> bool {
        if !self.can_edit() {
            return false;
        }
        let Some(sess) = self.shared.session() else { return false };
        match f(&sess) {
            Ok(()) => {
                self.shared.bump_index();
                self.reload_items();
                true
            }
            Err(e) => {
                self.toast(format!("{e:#}"));
                false
            }
        }
    }

    pub(super) fn move_items(&mut self, ctx: &egui::Context, ids: Vec<String>, target: MoveTarget) {
        if !self.can_edit() {
            return;
        }
        let album = match target {
            MoveTarget::To(a) => a,
            MoveTarget::New(name) => {
                let Some(sess) = self.shared.session() else { return };
                match sess.create_album(&name) {
                    Ok(id) => Some(id),
                    Err(e) => return self.toast(format!("{e:#}")),
                }
            }
        };
        let name = album
            .as_ref()
            .and_then(|id| self.shared.session().and_then(|s| s.index.lock().unwrap().album(id).map(|a| a.name.clone())))
            .unwrap_or_else(|| "Unsorted".into());
        let n = ids.len();
        let viewer_pos = self.viewer.as_ref().map(|v| v.pos);
        if self.op(|s| s.move_items(&ids, album.as_deref())) {
            self.selected.clear();
            self.toast(format!("Moved {n} to {name}"));
            // The viewed item may have left this album.
            if let (Some(pos), Some(v)) = (viewer_pos, &self.viewer) {
                if !self.view.iter().any(|&i| self.items[i].id == v.item.id) {
                    self.after_removed_from_view(ctx, pos);
                }
            }
        }
    }
}
