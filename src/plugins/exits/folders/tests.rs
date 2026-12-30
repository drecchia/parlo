use std::path::{Path, PathBuf};

use serde_json::json;

use super::*;
use crate::plugins::manifest::tests::a_folder;

struct Home(tempfile::TempDir);

impl Home {
    fn new() -> Self {
        let home = Self(tempfile::tempdir().unwrap());
        for folder in ["calls/2026", "secret", "parlo", "calls/.ssh"] {
            fs::create_dir_all(home.path(folder)).unwrap();
        }
        for file in [
            "calls/a.txt",
            "calls/2026/b.txt",
            "secret/key.txt",
            "parlo/session.db",
            "calls/.ssh/id",
        ] {
            fs::write(home.path(file), file).unwrap();
        }
        home
    }

    fn path(&self, inside: &str) -> PathBuf {
        self.0.path().join(native(inside))
    }

    fn root(&self) -> Root {
        Root::new(self.path("calls"), true)
    }

    fn fence(&self) -> Fence {
        Fence::new(&[self.path("parlo")])
    }
}

/// Windows lets a user make links only with a right they may lack.
fn link(to: &Path, at: &Path) -> bool {
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(to, at);
    #[cfg(windows)]
    let made = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(at)
        .arg(to)
        .output()
        .map(|_| ());
    made.is_ok() && fs::symlink_metadata(at).is_ok()
}

fn refusal<T: std::fmt::Debug>(answer: Result<T, Error>) -> String {
    answer.unwrap_err().code
}

#[test]
fn a_path_never_leaves_its_folder() {
    let home = Home::new();
    let (root, fence) = (home.root(), home.fence());
    assert!(place(&root, "2026/b.txt", &fence).is_ok());
    for path in [
        "",
        ".",
        "..",
        "../secret/key.txt",
        "2026/../../secret/key.txt",
        "/etc/passwd",
        "a//b",
        "a/",
        "..\\secret\\key.txt",
        "nul",
        "con.txt",
        "a.",
        "a\0b",
    ] {
        assert_eq!(
            refusal(place(&root, path, &fence)),
            code::INVALID_PARAMS,
            "{path:?}"
        );
    }
    // Only there it is more than a part of a name.
    for path in ["C:/x", "a.txt:stream"] {
        let there = place(&root, path, &fence);
        assert_eq!(there.is_ok(), cfg!(unix), "{path}");
    }
}

#[test]
fn a_link_out_of_the_folder_leads_nowhere() {
    let home = Home::new();
    let (root, fence) = (home.root(), home.fence());
    if !link(&home.path("secret"), &home.path("calls/out")) {
        return;
    }
    for path in ["out", "out/key.txt", "out/new.txt", "out/new/file.txt"] {
        assert_eq!(
            refusal(place(&root, path, &fence)),
            code::OUT_OF_SCOPE,
            "{path}"
        );
    }
    assert_eq!(
        refusal(create(&root, "out/new.txt", &fence)),
        code::OUT_OF_SCOPE
    );
    assert_eq!(
        refusal(write(&root, "out/key.txt", "x", &fence)),
        code::OUT_OF_SCOPE
    );
    let whole_path = home.path("calls/out/key.txt");
    let whole_path = whole_path.to_str().unwrap();
    assert_eq!(
        refusal(whole(std::slice::from_ref(&root), whole_path, &fence)),
        code::OUT_OF_SCOPE
    );
    assert_eq!(
        fs::read_to_string(home.path("secret/key.txt")).unwrap(),
        "secret/key.txt"
    );
    let listed = list(&root, None, None, 10, &fence).unwrap();
    assert!(listed.entries.iter().all(|entry| entry.path != "out"));
}

#[test]
fn what_is_parlos_own_and_what_holds_keys_is_out_of_reach() {
    let home = Home::new();
    let fence = home.fence();
    // The user granted a folder around it.
    let around = Root::new(home.0.path().to_owned(), true);
    for path in ["parlo/session.db", "calls/.ssh/id", "calls/.SSH/id"] {
        assert_eq!(
            refusal(place(&around, path, &fence)),
            code::OUT_OF_SCOPE,
            "{path}"
        );
    }
    assert!(place(&around, "calls/a.txt", &fence).is_ok());
    assert!(!fence.may_grant(&home.path("parlo")));
    assert!(!fence.may_grant(&home.path("parlo/plugins")));
    assert!(!fence.may_grant(&home.path("calls/.ssh")));
    assert!(fence.may_grant(&home.path("calls")));
    let paths: Vec<_> = list(&around, None, None, 10, &fence).unwrap().entries;
    assert_eq!(
        paths.iter().map(|entry| &*entry.path).collect::<Vec<_>>(),
        ["calls", "secret"]
    );
}

#[test]
fn a_whole_path_outside_says_nothing_of_what_is_there() {
    let home = Home::new();
    let (roots, fence) = ([home.root()], home.fence());
    let ask = |path: &str| whole(&roots, home.path(path).to_str().unwrap(), &fence);
    assert!(open(&ask("calls/a.txt").unwrap()).is_ok());
    assert_eq!(
        refusal(open(&ask("calls/none.txt").unwrap())),
        code::NOT_FOUND
    );
    assert_eq!(refusal(open(&ask("calls/2026").unwrap())), code::NOT_A_FILE);
    assert_eq!(
        refusal(ask("secret/key.txt")),
        refusal(ask("secret/none.txt"))
    );
    assert_eq!(refusal(ask("calls")), code::OUT_OF_SCOPE);
    assert_eq!(refusal(whole(&roots, "a.txt", &fence)), code::OUT_OF_SCOPE);
}

#[test]
fn a_file_is_made_once_and_written_over_whole() {
    let home = Home::new();
    let (root, fence) = (home.root(), home.fence());
    create(&root, "2027/1/c.txt", &fence).unwrap();
    assert_eq!(refusal(create(&root, "2027/1/c.txt", &fence)), code::EXISTS);
    write(&root, "2027/1/c.txt", "two", &fence).unwrap();
    assert_eq!(
        fs::read_to_string(home.path("calls/2027/1/c.txt")).unwrap(),
        "two"
    );
    assert_eq!(refusal(write(&root, "2027", "x", &fence)), code::NOT_A_FILE);
    // Nothing of the way there is left.
    assert_eq!(fs::read_dir(home.path("calls/2027/1")).unwrap().count(), 1);
    let read_only = Root::new(home.path("calls"), false);
    assert_eq!(refusal(create(&read_only, "d.txt", &fence)), code::REFUSED);
    assert_eq!(
        refusal(write(&read_only, "a.txt", "x", &fence)),
        code::REFUSED
    );
}

#[test]
fn a_list_goes_on_where_it_stopped() {
    let home = Home::new();
    let (root, fence) = (home.root(), home.fence());
    let first = list(&root, None, None, 1, &fence).unwrap();
    assert_eq!(
        (&*first.entries[0].path, first.entries[0].folder),
        ("2026", true)
    );
    let rest = list(&root, None, first.after.as_deref(), 9, &fence).unwrap();
    // `.ssh` is not told of.
    assert_eq!(rest.entries.len(), 1);
    assert_eq!((&*rest.entries[0].path, rest.after), ("a.txt", None));
    let inside = list(&root, Some("2026"), None, 9, &fence).unwrap();
    assert_eq!(inside.entries[0].path, "2026/b.txt");
    assert_eq!(
        refusal(list(&root, Some("none"), None, 9, &fence)),
        code::NOT_FOUND
    );
}

#[test]
fn a_folder_chosen_before_can_still_be_read() {
    let home = Home::new();
    let setting = a_folder();
    let (one, two) = (home.path("calls"), home.path("secret"));
    let first = Granted::default().choose(&setting, Some(one.clone()));
    let second = first.choose(&setting, Some(two.clone()));
    let roots_of = |granted: &Granted| roots(&setting, granted.clone(), None);
    let now = roots_of(&second);
    assert_eq!((&now[0].path, now[0].writable), (&two, true));
    let old = now.iter().find(|root| root.path == one).unwrap();
    assert!(!old.writable);
    // The same id as when it was in use: records name files by it.
    assert_eq!(old.id, Root::new(one.clone(), true).id);
    // Back to it, it is there once.
    let back = roots_of(&second.clone().choose(&setting, Some(one.clone())));
    assert_eq!(back.iter().filter(|root| root.path == one).count(), 1);
    assert!(back[0].writable && back[0].path == one);
    assert!(
        !roots_of(&second.take_away(&one))
            .iter()
            .any(|root| root.path == one)
    );
    let named = std::env::join_paths([&one]).unwrap();
    let named = roots(&setting, Granted::default(), Some(named));
    assert!(named.iter().any(|root| root.path == one && !root.writable));
    assert_eq!(Granted::read(Some(&json!({"now": 5}))), Granted::default());
}

#[test]
fn only_what_is_what_it_says_is_opened() {
    let home = Home::new();
    let (root, fence) = (home.root(), home.fence());
    let is = |name: &str, bytes: &[u8]| {
        fs::write(home.path("calls").join(name), bytes).unwrap();
        is_harmless(&place(&root, name, &fence).unwrap())
    };
    assert!(is("a.md", b"# Hi"));
    assert!(is("a.ogg", b"OggS\0\0"));
    assert!(!is("b.ogg", b"MZ\x90\0"));
    assert!(!is("b.txt", b"MZ\x90\0"));
    assert!(!is("a.html", b"<script>"));
    assert!(!is("a.exe", b"MZ"));
}

/// A system that only writes down which paths it is asked about.
#[derive(Default)]
struct Asked(std::sync::Mutex<Vec<PathBuf>>);

impl Disk for Asked {
    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        self.0.lock().unwrap().push(path.to_owned());
        Ok(path.to_owned())
    }

    fn is_there(&self, path: &Path) -> bool {
        self.0.lock().unwrap().push(path.to_owned());
        true
    }

    fn link(&self, path: &Path) -> io::Result<Option<PathBuf>> {
        self.0.lock().unwrap().push(path.to_owned());
        Ok(None)
    }
}

#[cfg(windows)]
const CALLS: &str = r"C:\calls";
#[cfg(unix)]
const CALLS: &str = "/calls";

/// Resolving a name of another computer tells it who the user is, and the name
/// itself can hold what a plugin read.
#[test]
fn nothing_is_resolved_before_its_text_lies_in_a_granted_folder() {
    let disk = std::sync::Arc::new(Asked::default());
    let fence = Fence::on(disk.clone(), &[]);
    let roots = [Root::new(CALLS.into(), true)];
    for path in [
        r"\\what-it-read.evil.example\s\x",
        r"//what-it-read.evil.example/s/x",
        r"\\?\UNC\what-it-read.evil.example\s\x",
        r"\\.\UNC\what-it-read.evil.example\s\x",
        r"\\.\C:\calls\a.txt",
        r"\\.\pipe\x",
        r"\\?\GLOBALROOT\Device\Mup\evil.example\s\x",
        r"Z:\x",
        r"C:\callsx\a.txt",
        r"C:\other\..\calls\a.txt",
        r"C:\calls\..\..\x",
        r"\\?\C:\calls\//what-it-read.evil.example/s/x",
        r"\\?\C:\calls\/\what-it-read.evil.example\s\x",
        r"\\?\C:\calls\C:/x",
        r"\\?\C:\calls\2026/a.txt",
        r"C:\calls\a.txt:stream",
        "/net/evil.example/x",
        "/calls/../etc/passwd",
    ] {
        for roots in [&roots[..], &[]] {
            assert_eq!(
                refusal(whole(roots, path, &fence)),
                code::OUT_OF_SCOPE,
                "{path}"
            );
        }
    }
    let asked = disk.0.lock().unwrap();
    let outside: Vec<_> = asked.iter().filter(|path| **path != *CALLS).collect();
    assert!(outside.is_empty(), "{outside:?}");
}

/// One that comes from elsewhere picks no folder of its own, and none of
/// another plugin.
#[test]
fn a_default_folder_lies_in_the_plugins_own() {
    let folder = default(&a_folder()).unwrap();
    let end: PathBuf = [
        "Parlo plugins",
        "ada.fixture",
        "Parlo fixture that is not there",
    ]
    .iter()
    .collect();
    assert!(folder.ends_with(end), "{folder:?}");
}

/// A granted folder is for the plugin's files, not for a program that starts
/// with the next shell.
#[test]
fn nothing_is_written_where_programs_start_by_themselves() {
    let home = Home::new();
    let (root, fence) = (home.root(), home.fence());
    for path in [
        "PowerShell/Microsoft.PowerShell_profile.ps1",
        "a/windowspowershell/x.ps1",
        "Start Menu/Programs/Startup/x.cmd",
        "Library/LaunchAgents/x.plist",
        ".bashrc",
        ".config/autostart/x.desktop",
    ] {
        assert_eq!(
            refusal(write(&root, path, "x", &fence)),
            code::REFUSED,
            "{path}"
        );
        assert_eq!(
            refusal(create(&root, path, &fence)),
            code::REFUSED,
            "{path}"
        );
    }
    write(&root, "Startup/plan.md", "x", &fence).unwrap();
    assert!(!home.path("calls/PowerShell").exists());
}

/// Whoever can also write in the folder may put a link in the place of a file
/// that was checked.
#[test]
fn a_file_that_is_another_by_the_time_it_is_open_is_refused() {
    let home = Home::new();
    let real = |path: &str| fs::canonicalize(home.path(path)).unwrap();
    let file = File::open(home.path("secret/key.txt")).unwrap();
    assert!(still_at(&file, &real("secret/key.txt")).is_ok());
    assert!(still_at(&file, &real("calls/a.txt")).is_err());
}

/// A link in a folder leads where its target says, and that can be another
/// computer.
#[test]
fn a_link_to_another_computer_is_not_followed() {
    struct Linked(std::sync::Mutex<Vec<PathBuf>>, PathBuf);
    impl Disk for Linked {
        fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
            self.0.lock().unwrap().push(path.to_owned());
            Ok(path.to_owned())
        }
        fn link(&self, path: &Path) -> io::Result<Option<PathBuf>> {
            Ok(path.ends_with("link").then(|| self.1.clone()))
        }
    }
    let root = Root::new(CALLS.into(), true);
    let asks = |to: &str| {
        let disk = std::sync::Arc::new(Linked(Default::default(), to.into()));
        let fence = Fence::on(disk.clone(), &[]);
        let there = place(&root, "link/a.txt", &fence).is_ok();
        let asked = disk.0.lock().unwrap().len();
        (there, asked)
    };
    // Only the folder itself was looked up.
    #[cfg(windows)]
    for to in [
        r"\\evil.example\s",
        r"\\?\UNC\evil.example\s",
        r"\\.\pipe\x",
    ] {
        assert_eq!(asks(to), (false, 1), "{to}");
    }
    assert!(asks("2026").0);
}

/// Whatever a plugin names, and wherever a link in the folder leads, the system
/// is only asked about what lies in a granted folder, name by name.
#[test]
fn no_mix_of_prefixes_separators_and_names_gets_out_of_a_granted_folder() {
    /// The same numbers in every run.
    struct Dice(std::cell::Cell<u64>);
    impl Dice {
        fn below(&self, most: usize) -> usize {
            let mut x = self.0.get();
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0.set(x);
            (x >> 16) as usize % most
        }

        fn mix(&self) -> String {
            let start = [
                "",
                CALLS,
                CALLS,
                "/",
                "\\",
                "//",
                r"\\",
                r"\\?\",
                "//?/",
                r"\??\",
                r"\\.\",
                r"\\?\UNC\",
                r"\\?\C:\calls\",
                r"\\?\c:\CALLS\",
                r"C:\calls\",
                "C:/calls/",
                r"\\files.example\team\calls\",
                "//FILES.example/team/calls/",
                r"\\?\UNC\files.example\team\calls\",
                r"\\?\Volume{1}\",
            ];
            let piece = [
                "/",
                "/",
                "\\",
                "\\",
                "//",
                r"\\",
                ".",
                "..",
                ":",
                "C:",
                "?",
                "*",
                "\0",
                "\n",
                " ",
                "calls",
                "link",
                "link",
                "a.txt",
                "2026",
                "UNC",
                "GLOBALROOT",
                "evil.example",
                "é",
            ];
            let mut mix = start[self.below(start.len())].to_owned();
            for _ in 0..self.below(9) {
                mix.push_str(piece[self.below(piece.len())]);
            }
            mix
        }
    }

    struct Tricky {
        asked: std::sync::Mutex<Vec<PathBuf>>,
        target: std::sync::Mutex<String>,
    }
    impl Disk for Tricky {
        fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
            self.asked.lock().unwrap().push(path.to_owned());
            Ok(path.to_owned())
        }
        fn is_there(&self, path: &Path) -> bool {
            self.asked.lock().unwrap().push(path.to_owned());
            true
        }
        fn link(&self, path: &Path) -> io::Result<Option<PathBuf>> {
            self.asked.lock().unwrap().push(path.to_owned());
            let is_link = path.to_string_lossy().ends_with("link");
            Ok(is_link.then(|| self.target.lock().unwrap().clone().into()))
        }
    }

    #[cfg(windows)]
    let granted = [CALLS, r"\\files.example\team\calls"];
    #[cfg(unix)]
    let granted = [CALLS, "/files/team"];
    let separators: &[char] = if cfg!(windows) { &['/', '\\'] } else { &['/'] };
    let lies_inside = |path: &Path| {
        let path = path.to_str().expect("it was made of text");
        granted.iter().any(|root| {
            path.strip_prefix(root).is_some_and(|rest| {
                let Some(rest) = rest.strip_prefix(std::path::MAIN_SEPARATOR) else {
                    return rest.is_empty();
                };
                rest.split(separators).all(|name| {
                    !matches!(name, "" | "." | "..")
                        && !name.contains(['/', '\\'])
                        && (cfg!(unix) || !name.contains(':'))
                        && !name.contains(char::is_control)
                })
            })
        })
    };

    let disk = std::sync::Arc::new(Tricky {
        asked: Default::default(),
        target: Default::default(),
    });
    let fence = Fence::on(disk.clone(), &[]);
    let roots = granted.map(|root| Root::new(root.into(), true));
    let dice = Dice(std::cell::Cell::new(0x9e37_79b9_7f4a_7c15));
    let (mut found, mut linked) = (0, 0);
    for _ in 0..100_000 {
        let (path, target) = (dice.mix(), dice.mix());
        disk.target.lock().unwrap().clone_from(&target);
        let there = [
            whole(&roots, &path, &fence),
            place(&roots[0], &path, &fence),
        ];
        for asked in disk.asked.lock().unwrap().drain(..) {
            assert!(
                lies_inside(&asked),
                "{path:?}, linked to {target:?}, asks for {asked:?}"
            );
        }
        for there in there.into_iter().flatten() {
            assert!(lies_inside(&there.real), "{path:?} is {there:?}");
            found += 1;
            linked += usize::from(path.contains("link") && !there.real.ends_with("link"));
        }
    }
    assert!(
        found > 1000 && linked > 20,
        "{found} found, {linked} by a link"
    );
}
