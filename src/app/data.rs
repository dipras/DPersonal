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
        sort_games(&mut games, self.game_sort_by, self.game_sort_desc);
        let game_tags: BTreeSet<String> = games.iter().flat_map(|g| g.tags.iter().cloned()).collect();
        self.game_filter.retain(|t| game_tags.contains(t));
        self.game_tags = game_tags.into_iter().collect();
        self.games = games;
        sort_items(&mut items, self.sort_by, self.sort_desc);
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
                    cover_at: 0,
                    latest: a.created,
                    latest_date: 0,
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
            cover_at: 0,
            latest: 0,
            latest_date: 0,
        });
        for it in &items {
            let key = Self::album_of(&ids, it).map(str::to_string);
            let c = cards.get_mut(&key).unwrap();
            match it.kind {
                Kind::Image => c.photos += 1,
                Kind::Video => c.videos += 1,
            }
            c.latest = c.latest.max(it.added);
            c.latest_date = c.latest_date.max(it.modified);
            if it.thumb.is_some() && (c.cover.is_none() || it.added > c.cover_at) {
                c.cover = it.thumb.clone(); // newest item with a thumbnail
                c.cover_at = it.added;
            }
        }
        for a in &albums {
            if let Some(t) = a.cover.as_ref().and_then(|cid| items.iter().find(|it| &it.id == cid)).and_then(|it| it.thumb.clone()) {
                cards.get_mut(&Some(a.id.clone())).unwrap().cover = Some(t);
            }
        }
        let unsorted = cards.remove(&None).unwrap();
        let mut list: Vec<AlbumCard> = cards.into_values().collect();
        sort_cards(&mut list, self.sort_by, self.sort_desc);
        if unsorted.photos + unsorted.videos > 0 {
            list.insert(0, unsorted);
        }

        // One shared tag list: album tags + tags of Unsorted media.
        let unsorted_tags: BTreeSet<String> =
            items.iter().filter(|it| Self::album_of(&ids, it).is_none()).flat_map(|it| it.tags.iter().cloned()).collect();
        let tags: Vec<String> =
            albums.iter().flat_map(|a| a.tags.iter().cloned()).chain(unsorted_tags.iter().cloned()).collect::<BTreeSet<_>>().into_iter().collect();
        self.tags.retain(|t| tags.contains(t));
        self.all_tags = tags;

        let mut unfinished: Vec<usize> = (0..items.len()).filter(|&i| items[i].resume.is_some()).collect();
        unfinished.sort_by_key(|&i| std::cmp::Reverse(items[i].resume.map(|r| r.at)));
        self.unfinished = unfinished;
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
            .filter(|(_, c)| self.tags.matches(&c.tags))
            .filter(|(_, c)| q.is_empty() || c.name.to_lowercase().contains(&q) || c.tags.iter().any(|t| t.contains(&q)))
            .map(|(i, _)| i)
            .collect();
    }

    pub(super) fn filter_active(&self) -> bool {
        self.tags.active()
    }

    /// Tags offered by the filter here: of albums and Unsorted media (home), or Unsorted media only.
    fn tag_facets(&self) -> Vec<Facet> {
        let home = match &self.place {
            Place::Albums => true,
            Place::Album(None) => false,
            _ => return Vec::new(),
        };
        let albums = self.albums.iter().filter(|_| home).map(|a| a.tags.as_slice());
        let media = self.items.iter().filter(|it| Self::album_of(&self.album_ids, it).is_none()).map(|it| it.tags.as_slice());
        self.tags.facets(albums.chain(media))
    }

    pub(super) fn refilter(&mut self) {
        self.recompute_cards();
        self.recompute_view();
    }

    pub(super) fn recompute_view(&mut self) {
        self.facets = self.tag_facets();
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
                        .filter(|(_, it)| self.tags.matches(&it.tags))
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
            let tags_ok = !unsorted || self.tags.matches(&it.tags);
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

    /// Continue a video from the home page.
    pub(super) fn open_unfinished(&mut self, id: &str) {
        let Some(it) = self.items.iter().find(|it| it.id == id) else { return };
        self.open_album(Self::album_of(&self.album_ids, it).map(str::to_string));
        // Unsorted keeps its tag filter, which can hide the video.
        if let Some(pos) = self.view.iter().position(|&i| self.items[i].id == id) {
            self.open_viewer(pos);
        }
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
    /// The library needs no password on this PC, only over the network.
    pub(super) fn op(&mut self, f: impl FnOnce(&Session) -> anyhow::Result<()>) -> bool {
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

    /// Move to another space. Asks first when private media would no longer be encrypted.
    pub(super) fn transfer(&mut self, ctx: &egui::Context, moving: Moving) {
        if !self.in_private || !moving.to.vault.plain {
            return self.start_transfer(ctx, moving);
        }
        let what = match (&moving.album, moving.ids.as_slice()) {
            (Some(a), ids) => format!("\"{}\" ({} files)", self.albums.iter().find(|x| &x.id == a).map_or("", |x| &x.name), ids.len()),
            (None, [id]) => self.items.iter().find(|i| &i.id == id).map_or("1 file".into(), |i| format!("\"{}\"", truncate(&i.name, 60))),
            (None, ids) => format!("{} files", ids.len()),
        };
        self.dialog = Some(Dialog::Publish { moving, what });
    }

    pub(super) fn start_transfer(&mut self, ctx: &egui::Context, moving: Moving) {
        let Some(from) = self.shared.session() else { return };
        if self.shared.importing.swap(true, Ordering::SeqCst) {
            return self.toast(BUSY);
        }
        // Don't keep a file open that is about to go.
        if self.viewer.as_ref().is_some_and(|v| moving.ids.contains(&v.item.id)) {
            if self.view.len() > 1 {
                self.step(1);
            } else {
                self.close_viewer(ctx);
            }
        }
        self.selected.clear();
        self.toast(format!("Moving to {}…", moving.place));
        let dest = match moving.target {
            MoveTarget::To(a) => importer::Dest::Album(a),
            MoveTarget::New(name) => importer::Dest::Named(name.trim().to_string()),
        };
        let job = crate::transfer::Job { from, to: moving.to, ids: moving.ids, dest, album: moving.album, outside: moving.outside, place: moving.place };
        let st = self.shared.clone();
        std::thread::spawn(move || crate::transfer::run(st, job));
    }

    pub(super) fn move_items(&mut self, ctx: &egui::Context, ids: Vec<String>, target: MoveTarget) {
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

/// Names with numbers in order: "IMG_2" before "IMG_10". Case-insensitive.
pub(super) fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let (mut a, mut b) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (a.peek().copied(), b.peek().copied()) {
            (None, None) => return Ordering::Equal,
            (None, _) => return Ordering::Less,
            (_, None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let num = |it: &mut std::iter::Peekable<std::str::Chars>| {
                    let mut s = String::new();
                    while let Some(c) = it.peek().copied().filter(char::is_ascii_digit) {
                        s.push(c);
                        it.next();
                    }
                    s
                };
                let (na, nb) = (num(&mut a), num(&mut b));
                let (ta, tb) = (na.trim_start_matches('0'), nb.trim_start_matches('0'));
                let o = ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb));
                if o != Ordering::Equal {
                    return o;
                }
            }
            (Some(x), Some(y)) => {
                let o = x.to_lowercase().cmp(y.to_lowercase());
                if o != Ordering::Equal {
                    return o;
                }
                a.next();
                b.next();
            }
        }
    }
}

fn sort_items(items: &mut [Item], by: crate::config::SortBy, desc: bool) {
    use crate::config::SortBy;
    items.sort_by(|a, b| {
        let o = match by {
            SortBy::Added => a.added.cmp(&b.added),
            SortBy::Date => a.modified.cmp(&b.modified),
            SortBy::Name => natural_cmp(&a.name, &b.name),
        };
        let o = if desc { o.reverse() } else { o };
        o.then_with(|| natural_cmp(&a.name, &b.name))
    });
}

/// Albums in the same order as media (Unsorted stays first).
fn sort_cards(cards: &mut [AlbumCard], by: crate::config::SortBy, desc: bool) {
    use crate::config::SortBy;
    cards.sort_by(|a, b| {
        let o = match by {
            SortBy::Added => a.latest.cmp(&b.latest),
            SortBy::Date => a.latest_date.cmp(&b.latest_date),
            SortBy::Name => natural_cmp(&a.name, &b.name),
        };
        let o = if desc { o.reverse() } else { o };
        o.then_with(|| natural_cmp(&a.name, &b.name))
    });
}

/// Orders offered by the games sort menu: (by, descending, label). The first is the default.
pub(super) const GAME_ORDERS: [(crate::config::GameSortBy, bool, &str); 7] = {
    use crate::config::GameSortBy::{Added, Name, Played, Size};
    [
        (Played, true, "Recently played"),
        (Added, true, "Recently added"),
        (Added, false, "First added"),
        (Name, false, "Name A–Z"),
        (Name, true, "Name Z–A"),
        (Size, true, "Largest first"),
        (Size, false, "Smallest first"),
    ]
};

/// Games in the chosen order. Ties go by name, A–Z whatever the direction; equal names keep their index order.
/// Never-played games count as played before everything, so they come last when `desc` (the default order).
fn sort_games(games: &mut [Game], by: crate::config::GameSortBy, desc: bool) {
    use crate::config::GameSortBy;
    games.sort_by(|a, b| {
        let o = match by {
            GameSortBy::Played => a.last_played.cmp(&b.last_played),
            GameSortBy::Added => a.added.cmp(&b.added),
            GameSortBy::Name => natural_cmp(&a.name, &b.name),
            GameSortBy::Size => a.content.cmp(&b.content),
        };
        let o = if desc { o.reverse() } else { o };
        if by == GameSortBy::Played {
            // Kept exactly as the page has always ordered it: plain lowercase, not natural order.
            o.then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        } else {
            o.then_with(|| natural_cmp(&a.name, &b.name))
        }
    });
}

#[cfg(test)]
mod tests {
    use super::{natural_cmp, sort_games, GAME_ORDERS};
    use crate::config::{Config, GameSortBy};
    use crate::index::Game;
    use std::cmp::Ordering;

    fn game(name: &str, added: u64, last_played: Option<u64>, content: u64) -> Game {
        Game {
            id: format!("id-{name}-{added}"),
            name: name.into(),
            exe: "a.exe".into(),
            exes: Vec::new(),
            size: content * 2, // container: must never decide the order
            content,
            added,
            last_played,
            letter: None,
            tags: Vec::new(),
            cover: None,
            icon: None,
        }
    }

    fn names(games: &[Game]) -> Vec<&str> {
        games.iter().map(|g| g.name.as_str()).collect()
    }

    fn sample() -> Vec<Game> {
        vec![
            game("Zelda", 10, Some(500), 300),
            game("alpha", 30, None, 100),
            game("Beta", 20, Some(900), 300),
            game("Gamma", 40, None, 50),
        ]
    }

    #[test]
    fn default_order_matches_what_the_page_always_did() {
        // The old inline sort, as the reference.
        let legacy = |v: &mut Vec<Game>| {
            v.sort_by(|a, b| b.last_played.cmp(&a.last_played).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
        };
        let mut v = sample();
        v.extend([game("Game 10", 50, None, 1), game("Game 2", 60, None, 1), game("BETA", 70, Some(900), 1), game("beta", 80, Some(900), 1)]);
        let mut old = v.clone();
        legacy(&mut old);
        let c = Config::default();
        sort_games(&mut v, c.game_sort_by, c.game_sort_desc);
        let ids = |v: &[Game]| v.iter().map(|g| g.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(&v), ids(&old));
        // Played first, newest on top; never played last, by name (case ignored).
        assert_eq!(names(&v), ["Beta", "BETA", "beta", "Zelda", "alpha", "Game 10", "Game 2", "Gamma"]);
    }

    #[test]
    fn default_is_the_first_menu_entry() {
        let c = Config::default();
        assert_eq!((GAME_ORDERS[0].0, GAME_ORDERS[0].1), (c.game_sort_by, c.game_sort_desc));
        for (i, a) in GAME_ORDERS.iter().enumerate() {
            assert!(GAME_ORDERS.iter().skip(i + 1).all(|b| (a.0, a.1) != (b.0, b.1)), "{} is listed twice", a.2);
        }
    }

    #[test]
    fn played_oldest_first_puts_never_played_first() {
        let mut v = sample();
        sort_games(&mut v, GameSortBy::Played, false);
        assert_eq!(names(&v), ["alpha", "Gamma", "Zelda", "Beta"]);
    }

    #[test]
    fn added_both_ways() {
        let mut v = sample();
        sort_games(&mut v, GameSortBy::Added, true);
        assert_eq!(names(&v), ["Gamma", "alpha", "Beta", "Zelda"]);
        sort_games(&mut v, GameSortBy::Added, false);
        assert_eq!(names(&v), ["Zelda", "Beta", "alpha", "Gamma"]);
    }

    #[test]
    fn name_ignores_case_and_reads_numbers() {
        let mut v = vec![game("zeta", 1, None, 1), game("Alpha", 2, None, 1), game("beta 10", 3, None, 1), game("Beta 2", 4, None, 1), game("alpine", 5, None, 1)];
        sort_games(&mut v, GameSortBy::Name, false);
        assert_eq!(names(&v), ["Alpha", "alpine", "Beta 2", "beta 10", "zeta"]);
        sort_games(&mut v, GameSortBy::Name, true);
        assert_eq!(names(&v), ["zeta", "beta 10", "Beta 2", "alpine", "Alpha"]);
    }

    #[test]
    fn size_uses_the_game_files_and_breaks_ties_by_name() {
        let mut v = sample();
        sort_games(&mut v, GameSortBy::Size, true);
        assert_eq!(names(&v), ["Beta", "Zelda", "alpha", "Gamma"]);
        sort_games(&mut v, GameSortBy::Size, false);
        // Same size: still A–Z, not reversed.
        assert_eq!(names(&v), ["Gamma", "alpha", "Beta", "Zelda"]);
    }

    #[test]
    fn same_name_keeps_index_order_and_empty_list_is_fine() {
        for by in [GameSortBy::Played, GameSortBy::Added, GameSortBy::Name, GameSortBy::Size] {
            for desc in [true, false] {
                let mut v = vec![game("Twin", 1, None, 5), game("TWIN", 1, None, 5), game("twin", 1, None, 5)];
                sort_games(&mut v, by, desc);
                assert_eq!(names(&v), ["Twin", "TWIN", "twin"], "{by:?} {desc}");
                let mut none: Vec<Game> = Vec::new();
                sort_games(&mut none, by, desc);
            }
        }
    }

    #[test]
    fn natural_order() {
        assert_eq!(natural_cmp("IMG_2.jpg", "IMG_10.jpg"), Ordering::Less);
        assert_eq!(natural_cmp("img_002", "IMG_2"), Ordering::Equal);
        assert_eq!(natural_cmp("b", "A"), Ordering::Greater);
        assert_eq!(natural_cmp("Trip", "Trip 2"), Ordering::Less);
        let mut v = vec!["10", "9", "a1", "a10", "a2"];
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(v, ["9", "10", "a1", "a2", "a10"]);
    }
}
