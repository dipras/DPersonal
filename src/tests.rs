//! Crypto and vault tests: `cargo test`

use std::fs;
use std::path::PathBuf;

use crate::crypto;
use crate::object::{self, ObjectReader, CHUNK_SIZE};
use crate::vault::Vault;

fn tmp_dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("dpv-test-{name}-{}", crypto::random_id()));
    fs::create_dir_all(&d).unwrap();
    d
}

fn sample(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i * 31 % 251) as u8).collect()
}

#[test]
fn object_roundtrip_various_sizes() {
    let dir = tmp_dir("obj");
    let master = crypto::random::<32>();
    let cs = CHUNK_SIZE as usize;
    for len in [0, 1, 1000, cs - 1, cs, cs + 1, 3 * cs + 12345] {
        let data = sample(len);
        let id = crypto::random_id();
        let p = dir.join(format!("{id}.bin"));
        let h = object::encrypt_to(Some(&master), &id, data.as_slice(), len as u64, &p).unwrap();
        assert_eq!(object::read_all(Some(&master), &id, &p).unwrap(), data, "len {len}");
        assert_eq!(object::hash_object(Some(&master), &id, &p).unwrap(), h);
        // No plaintext in the encrypted file.
        if len >= 1000 {
            let raw = fs::read(&p).unwrap();
            assert!(!raw.windows(64).any(|w| w == &data[100..164]));
        }
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn object_random_access_chunks() {
    let dir = tmp_dir("ra");
    let master = crypto::random::<32>();
    let len = 2 * CHUNK_SIZE as usize + 777;
    let data = sample(len);
    let id = crypto::random_id();
    let p = dir.join("x.bin");
    object::encrypt_to(Some(&master), &id, data.as_slice(), len as u64, &p).unwrap();
    let mut r = ObjectReader::open(Some(&master), &id, &p).unwrap();
    assert_eq!(r.len(), len as u64);
    let cs = CHUNK_SIZE as usize;
    assert_eq!(r.read_chunk(2).unwrap(), data[2 * cs..]);
    assert_eq!(r.read_chunk(0).unwrap(), data[..cs]);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn object_detects_tampering_and_wrong_key() {
    let dir = tmp_dir("tamper");
    let master = crypto::random::<32>();
    let data = sample(5000);
    let id = crypto::random_id();
    let p = dir.join("x.bin");
    object::encrypt_to(Some(&master), &id, data.as_slice(), 5000, &p).unwrap();

    assert!(object::read_all(Some(&crypto::random::<32>()), &id, &p).is_err());
    assert!(object::read_all(Some(&master), &crypto::random_id(), &p).is_err());

    let mut raw = fs::read(&p).unwrap();
    raw[100] ^= 1;
    fs::write(&p, &raw).unwrap();
    assert!(object::read_all(Some(&master), &id, &p).is_err());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn vault_create_unlock_password() {
    let dir = tmp_dir("vault");
    let v = Vault::new(dir.join("v"));
    let (m1, idx) = v.create("correct-password").unwrap();
    assert!(idx.items.is_empty());
    assert!(v.create("again").is_err(), "must not overwrite a vault");

    let (m2, _) = v.unlock("correct-password").unwrap();
    assert_eq!(*m1, *m2);
    assert!(v.unlock("wrong-password").is_err());

    v.change_password("correct-password", "new-password").unwrap();
    assert!(v.unlock("correct-password").is_err());
    let (m3, _) = v.unlock("new-password").unwrap();
    assert_eq!(*m1, *m3, "master key unchanged after password change");

    let meta = fs::read_to_string(dir.join("v").join("vault.json")).unwrap();
    assert!(!meta.contains(&hex::encode(*m1)));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn game_letters_are_unique() {
    use crate::index::Game;
    use crate::shared::Session;
    use std::sync::Mutex;

    let dir = tmp_dir("games");
    let v = Vault::new(dir.join("v"));
    let (master, index) = v.create("test-password").unwrap();
    let sess = Session { vault: v.clone(), master, index: Mutex::new(index), subs: Default::default() };
    let game = |id: &str, letter: Option<char>| Game {
        id: id.into(),
        name: id.into(),
        exe: "a.exe".into(),
        exes: vec!["a.exe".into()],
        size: 1,
        content: 1,
        added: 0,
        last_played: None,
        letter,
        tags: Vec::new(),
        cover: None,
        icon: None,
    };
    sess.add_game(game("one", Some('Z'))).unwrap();
    sess.add_game(game("two", None)).unwrap();
    assert_eq!(sess.game_letters("two"), vec!['Z']);
    sess.edit_game("two", "two", "a.exe", 'Z', Vec::new()).unwrap(); // games may share a letter
    sess.edit_game("two", "Two", "a.exe", 'Y', vec!["rpg".into()]).unwrap();
    sess.set_game_image("two", true, Some(b"jpeg")).unwrap();
    let cover = sess.index.lock().unwrap().games[1].cover.clone().unwrap();
    assert!(v.object_path(&cover).is_file());
    sess.delete_game("two").unwrap();
    assert!(!v.object_path(&cover).is_file(), "cover removed with the game");
    sess.add_game(game("two", Some('Y'))).unwrap();
    sess.edit_game("two", "Two", "a.exe", 'Y', vec!["rpg".into()]).unwrap();
    let (_, reloaded) = v.unlock("test-password").unwrap();
    assert_eq!(reloaded.games[1].letter, Some('Y'));
    assert_eq!(reloaded.games[1].name, "Two");
    assert_eq!(reloaded.games[1].tags, vec!["rpg".to_string()]);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn item_tags_persist_and_clear_on_move_to_album() {
    use crate::index::{Item, Kind};
    use crate::shared::Session;
    use std::sync::Mutex;

    let dir = tmp_dir("tags");
    let v = Vault::new(dir.join("v"));
    let (master, mut index) = v.create("test-password").unwrap();
    for id in ["a", "b"] {
        index.items.push(Item {
            id: id.into(),
            name: format!("{id}.jpg"),
            folder: String::new(),
            album: None,
            tags: Vec::new(),
            kind: Kind::Image,
            mime: "image/jpeg".into(),
            size: 1,
            added: 0,
            modified: 0,
            sha256: id.into(),
            thumb: None,
            subs: Vec::new(),
            resume: None,
            media: None,
        });
    }
    let sess = Session { vault: v.clone(), master, index: Mutex::new(index), subs: Default::default() };
    let ids = vec!["a".to_string(), "b".to_string()];
    let (beach, sun) = ("beach".to_string(), "sun".to_string());

    sess.tag_items(&ids, &[beach.clone(), sun.clone()], &[]).unwrap();
    sess.tag_items(&ids[1..], &[beach.clone()], &[sun.clone()]).unwrap(); // no duplicate, sun removed
    let (_, reloaded) = v.unlock("test-password").unwrap();
    assert_eq!(reloaded.items[0].tags, vec![beach.clone(), sun.clone()]);
    assert_eq!(reloaded.items[1].tags, vec![beach.clone()]);

    let album = sess.create_album("Trip").unwrap();
    sess.move_items(&ids[..1], Some(&album)).unwrap();
    let idx = sess.index.lock().unwrap();
    assert!(idx.items[0].tags.is_empty(), "tags dropped inside an album");
    assert_eq!(idx.items[1].tags, vec![beach]);
    drop(idx);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn archives_import_as_albums() {
    use crate::shared::{Session, Shared};
    use std::io::Write;
    use std::sync::{atomic::Ordering, Arc};

    let dir = tmp_dir("arc");
    let v = Vault::new(dir.join("v"));
    let (master, index) = v.create("test-password").unwrap();
    let st = Arc::new(Shared::new());
    st.config.lock().unwrap().delete_after_import = true; // in memory only
    st.set_session(Session { vault: v.clone(), master, index: std::sync::Mutex::new(index), subs: Default::default() });
    st.desktop_private.store(true, std::sync::atomic::Ordering::SeqCst);

    let src = dir.join("src");
    fs::create_dir_all(src.join("Inner")).unwrap();
    // ZIP with a nested folder and a non-media file.
    let zip_path = src.join("Beach Trip.zip");
    {
        let mut w = zip::ZipWriter::new(fs::File::create(&zip_path).unwrap());
        let o = zip::write::SimpleFileOptions::default();
        w.start_file("Day 1/a.jpg", o).unwrap();
        w.write_all(&sample(3000)).unwrap();
        w.start_file("b.mp4", o).unwrap();
        w.write_all(&sample(5000)[7..]).unwrap();
        w.start_file("notes.txt", o).unwrap();
        w.write_all(b"x").unwrap();
        w.finish().unwrap();
    }
    // RAR via WinRAR, if installed.
    let rar_exe = PathBuf::from(r"C:\Program Files\WinRAR\Rar.exe");
    let rar_path = src.join("Mountain.rar");
    if rar_exe.exists() {
        fs::write(src.join("Inner").join("c.png"), sample(4000)[3..].to_vec()).unwrap();
        fs::write(src.join("Inner").join("d.mkv"), sample(9000)[11..].to_vec()).unwrap();
        let ok = std::process::Command::new(&rar_exe)
            .args(["a", "-ep1", "-r", "-idq"])
            .arg(&rar_path)
            .arg(src.join("Inner"))
            .status()
            .unwrap()
            .success();
        assert!(ok, "rar failed");
        fs::remove_dir_all(src.join("Inner")).unwrap();
    }

    st.importing.store(true, Ordering::SeqCst);
    crate::importer::run(st.clone(), vec![src.clone()], None);
    let p = st.progress.lock().unwrap().clone().unwrap();
    assert!(p.errors.is_empty(), "{:?}", p.errors);

    let sess = st.session().unwrap();
    let idx = sess.index.lock().unwrap();
    let album_of = |name: &str| {
        let it = idx.items.iter().find(|i| i.name == name).unwrap_or_else(|| panic!("{name} missing"));
        idx.album(it.album.as_deref().unwrap()).unwrap().name.clone()
    };
    assert_eq!(album_of("a.jpg"), "Beach Trip");
    assert_eq!(album_of("b.mp4"), "Beach Trip");
    let data = object::read_all(sess.key(), &idx.items.iter().find(|i| i.name == "b.mp4").unwrap().id, &v.object_path(&idx.items.iter().find(|i| i.name == "b.mp4").unwrap().id)).unwrap();
    assert_eq!(data, sample(5000)[7..]);
    assert!(!zip_path.exists(), "zip deleted after import");
    if rar_exe.exists() {
        assert_eq!(album_of("c.png"), "Mountain");
        assert_eq!(album_of("d.mkv"), "Mountain");
        let d = idx.items.iter().find(|i| i.name == "d.mkv").unwrap();
        assert_eq!(object::read_all(sess.key(), &d.id, &v.object_path(&d.id)).unwrap(), sample(9000)[11..]);
        assert!(!rar_path.exists(), "rar deleted after import");
        assert_eq!(idx.items.len(), 4);
    }
    assert!(!v.root.join(".tmp").exists());
    drop(idx);
    fs::remove_dir_all(dir).unwrap();
}
#[test]
fn subtitles_import_with_their_video() {
    use crate::shared::Shared;
    use std::io::Write;
    use std::sync::Arc;

    const SRT: &str = "1\n00:00:01,000 --> 00:00:02,000\n";
    let dir = tmp_dir("subs");
    let st = Arc::new(Shared::for_test(&dir));
    crate::library::setup(&st, &dir.join("lib"), false).unwrap();
    st.config.lock().unwrap().delete_after_import = true;
    let src = dir.join("Films");
    fs::create_dir_all(&src).unwrap();
    for (i, n) in ["Film.mkv", "Film 2.mkv"].iter().enumerate() {
        fs::write(src.join(n), &sample(4000)[i..]).unwrap();
    }
    for n in ["Film.en.srt", "Film 2.srt", "Nothing.srt"] {
        fs::write(src.join(n), format!("{SRT}{n}\n")).unwrap();
    }
    {
        // The subtitle comes first in the archive.
        let mut w = zip::ZipWriter::new(fs::File::create(src.join("Trip.zip")).unwrap());
        let o = zip::write::SimpleFileOptions::default();
        for (n, data) in [("clip.id.srt", format!("{SRT}Halo\n").into_bytes()), ("clip.mp4", sample(5000)[7..].to_vec())] {
            w.start_file(n, o).unwrap();
            w.write_all(&data).unwrap();
        }
        w.finish().unwrap();
    }
    crate::importer::run(st.clone(), vec![src.clone()], None);
    let p = st.progress.lock().unwrap().clone().unwrap();
    assert_eq!(p.errors.len(), 1, "{:?}", p.errors);
    assert!(p.errors[0].starts_with("Nothing.srt"), "{:?}", p.errors);
    let left: Vec<String> = fs::read_dir(&src).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().to_string()).collect();
    assert_eq!(left, vec!["Nothing.srt"], "only the unmatched file stays");

    let sess = st.public().unwrap();
    let index = sess.vault.open_plain().unwrap();
    let item = |n: &str| index.items.iter().find(|i| i.name == n).unwrap().clone();
    for (video, sub) in [("Film.mkv", "Film.en.srt"), ("Film 2.mkv", "Film 2.srt"), ("clip.mp4", "clip.id.srt")] {
        assert_eq!(item(video).subs.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), vec![sub]);
    }
    let film = item("Film.mkv");
    let path = sess.vault.object_path(&film.subs[0].id);
    assert!(path.is_file());
    assert!(sess.add_sub(&film.id, "again.srt", &fs::read(&path).unwrap()).unwrap().is_none(), "same content is skipped");
    let more = sess.add_sub(&film.id, "more.srt", format!("{SRT}More\n").as_bytes()).unwrap().unwrap();
    assert!(sess.has_media(&more.id));
    sess.remove_sub(&film.id, &more.id).unwrap();
    assert!(!sess.vault.object_path(&more.id).exists() && !sess.has_media(&more.id));
    sess.delete_items(&[film.id]).unwrap();
    assert!(!path.exists(), "subtitles go with the video");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn game_sort_setting_defaults_to_the_old_order_and_persists() {
    use crate::config::{Config, GameSortBy};

    // A config written before the setting existed, with a media sort of its own.
    let old: Config = serde_json::from_str(r#"{"sort_by": "name", "sort_desc": false}"#).unwrap();
    assert_eq!((old.game_sort_by, old.game_sort_desc), (GameSortBy::Played, true));
    assert!(!old.sort_desc, "the media sort is a different setting");

    let dir = tmp_dir("game-sort");
    let path = dir.join("config.json");
    let sized = Config { game_sort_by: GameSortBy::Size, game_sort_desc: false, ..Config::default() };
    sized.save(&path).unwrap();
    let back = Config::load(&path);
    assert_eq!((back.game_sort_by, back.game_sort_desc), (GameSortBy::Size, false));
    assert_eq!(back.sort_by, Config::default().sort_by);
    fs::remove_dir_all(dir).unwrap();
}
