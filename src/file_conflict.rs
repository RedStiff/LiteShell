//! Name collisions of a paste or a drop, as Explorer's «Replace or skip»: the transfer is
//! planned as explicit `(from, to)` pairs for one `SHFileOperationW` (`FOF_MULTIDESTFILES`),
//! and each name already taken in the destination is asked about (or answered for all).

use std::collections::HashSet;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    /// A file: overwritten. A folder: the old one to the Recycle Bin, the new one in its place.
    Replace,
    /// The new item under a free name («name (2)»).
    KeepBoth,
    Skip,
    /// Folders: the content goes in, item by item (asked again for names taken inside).
    Merge,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// `all`: the same for every later collision of this kind (files / folders).
    Pick { choice: Choice, all: bool },
    /// The whole transfer is called off.
    Cancel,
}

/// A name taken: `src` would go to `dst`, which exists. `folders` when both are folders.
pub struct Conflict<'a> {
    pub src: &'a Path,
    pub dst: &'a Path,
    pub folders: bool,
}

#[derive(Debug, Default, PartialEq)]
pub struct Plan {
    pub pairs: Vec<(PathBuf, PathBuf)>,
    /// Replaced entirely: to the Recycle Bin before the transfer.
    pub recycle: Vec<PathBuf>,
    /// Source folders merged item by item, parents first: after a move, removed when empty.
    pub merged: Vec<PathBuf>,
}

/// Plan `sources` going into `root`. An item pasted into its own folder gets
/// «name - копія» unasked, as in Explorer. `None` = cancelled.
pub fn plan(sources: &[PathBuf], root: &Path, ask: &mut dyn FnMut(&Conflict) -> Answer) -> Option<Plan> {
    let mut planner = Planner { ask, plan: Plan::default(), taken: HashSet::new(), all_files: None, all_folders: None };
    planner.place(sources, root)?;
    Some(planner.plan)
}

struct Planner<'a> {
    ask: &'a mut dyn FnMut(&Conflict) -> Answer,
    plan: Plan,
    /// Destinations already in the plan (lower case): two sources of the same name.
    taken: HashSet<String>,
    all_files: Option<Choice>,
    all_folders: Option<Choice>,
}

fn key(path: &Path) -> String {
    path.to_string_lossy().trim_end_matches('\\').to_lowercase()
}

impl Planner<'_> {
    fn place(&mut self, sources: &[PathBuf], root: &Path) -> Option<()> {
        for src in sources {
            let Some(name) = src.file_name() else {
                continue;
            };
            let dst = root.join(name);
            if key(src) == key(&dst) {
                let copy = self.free_name(root, src, true);
                self.push(src, copy);
                continue;
            }
            if self.taken.contains(&key(&dst)) {
                let other = self.free_name(root, src, false);
                self.push(src, other);
                continue;
            }
            if !dst.exists() {
                self.push(src, dst);
                continue;
            }
            let folders = src.is_dir() && dst.is_dir();
            let sticky = if folders { self.all_folders } else { self.all_files };
            let choice = match sticky {
                Some(choice) => choice,
                None => match (self.ask)(&Conflict { src, dst: &dst, folders }) {
                    Answer::Cancel => return None,
                    Answer::Pick { choice, all } => {
                        if all {
                            *(if folders { &mut self.all_folders } else { &mut self.all_files }) = Some(choice);
                        }
                        choice
                    }
                },
            };
            match choice {
                Choice::Skip => {}
                Choice::KeepBoth => {
                    let other = self.free_name(root, src, false);
                    self.push(src, other);
                }
                Choice::Merge if folders => {
                    self.plan.merged.push(src.clone());
                    let mut children: Vec<PathBuf> = std::fs::read_dir(src)
                        .map(|dir| dir.flatten().map(|e| e.path()).collect())
                        .unwrap_or_default();
                    children.sort();
                    self.place(&children, &dst)?;
                }
                Choice::Replace | Choice::Merge => {
                    // A file over a file is overwritten; anything with a folder goes first.
                    if src.is_dir() || dst.is_dir() {
                        self.plan.recycle.push(dst.clone());
                    }
                    self.push(src, dst);
                }
            }
        }
        Some(())
    }

    fn push(&mut self, src: &Path, dst: PathBuf) {
        self.taken.insert(key(&dst));
        self.plan.pairs.push((src.to_path_buf(), dst));
    }

    /// «name (2).ext» (kept both) or «name - копія.ext» (a copy in its own folder), free on
    /// disk and in the plan.
    fn free_name(&self, root: &Path, src: &Path, copy: bool) -> PathBuf {
        let name = src.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let (stem, ext) = match name.rfind('.') {
            Some(dot) if dot > 0 && !src.is_dir() => (name[..dot].to_string(), name[dot..].to_string()),
            _ => (name.clone(), String::new()),
        };
        let word = crate::loc::t("копія", "Copy");
        let candidate = |n: u32| match (copy, n) {
            (true, 1) => format!("{stem} - {word}{ext}"),
            (true, n) => format!("{stem} - {word} ({n}){ext}"),
            (false, n) => format!("{stem} ({n}){ext}"),
        };
        (if copy { 1 } else { 2 }..)
            .map(|n| root.join(candidate(n)))
            .find(|p| !p.exists() && !self.taken.contains(&key(p)))
            .expect("some free name")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Tree(PathBuf);
    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn tree(tag: &str, files: &[&str]) -> Tree {
        let root = std::env::temp_dir().join(format!("LiteShellConflict-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for f in files {
            let path = root.join(f);
            if f.ends_with('\\') {
                std::fs::create_dir_all(&path).unwrap();
            } else {
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(&path, b"x").unwrap();
            }
        }
        Tree(root)
    }

    fn rel(t: &Tree, plan: &Plan) -> Vec<(String, String)> {
        let r = |p: &PathBuf| p.strip_prefix(&t.0).unwrap().to_string_lossy().into_owned();
        plan.pairs.iter().map(|(a, b)| (r(a), r(b))).collect()
    }

    fn never(_: &Conflict) -> Answer {
        panic!("asked")
    }

    #[test]
    fn no_collision_goes_straight_in() {
        let t = tree("plain", &["src\\a.txt", "src\\D\\x.txt", "dst\\"]);
        let plan = plan(&[t.0.join("src\\a.txt"), t.0.join("src\\D")], &t.0.join("dst"), &mut never).unwrap();
        assert_eq!(rel(&t, &plan), [("src\\a.txt".into(), "dst\\a.txt".into()), ("src\\D".into(), "dst\\D".into())]);
        assert!(plan.recycle.is_empty());
    }

    #[test]
    fn own_folder_gets_a_copy_name_unasked() {
        let t = tree("own", &["a.txt", "a - копія.txt", "D\\"]);
        let plan = plan(&[t.0.join("a.txt"), t.0.join("D")], &t.0, &mut never).unwrap();
        let word = crate::loc::t("копія", "Copy");
        let first = if word == "копія" { "a - копія (2).txt".to_string() } else { format!("a - {word}.txt") };
        assert_eq!(rel(&t, &plan), [("a.txt".into(), first), ("D".into(), format!("D - {word}"))]);
    }

    #[test]
    fn file_choices() {
        let t = tree("files", &["src\\a.txt", "src\\b.txt", "src\\c.txt", "dst\\a.txt", "dst\\b.txt", "dst\\c.txt"]);
        let srcs = [t.0.join("src\\a.txt"), t.0.join("src\\b.txt"), t.0.join("src\\c.txt")];
        let mut answers = vec![
            Answer::Pick { choice: Choice::Replace, all: false },
            Answer::Pick { choice: Choice::KeepBoth, all: false },
            Answer::Pick { choice: Choice::Skip, all: false },
        ]
        .into_iter();
        let plan = plan(&srcs, &t.0.join("dst"), &mut |_| answers.next().unwrap()).unwrap();
        assert_eq!(
            rel(&t, &plan),
            [("src\\a.txt".into(), "dst\\a.txt".into()), ("src\\b.txt".into(), "dst\\b (2).txt".into())]
        );
        assert!(plan.recycle.is_empty());
    }

    #[test]
    fn all_answers_the_rest_and_cancel_stops() {
        let t = tree("all", &["src\\a.txt", "src\\b.txt", "dst\\a.txt", "dst\\b.txt"]);
        let srcs = [t.0.join("src\\a.txt"), t.0.join("src\\b.txt")];
        let mut asked = 0;
        let plan = plan(&srcs, &t.0.join("dst"), &mut |_| {
            asked += 1;
            Answer::Pick { choice: Choice::Skip, all: true }
        })
        .unwrap();
        assert_eq!(asked, 1);
        assert!(plan.pairs.is_empty());
        assert!(super::plan(&srcs, &t.0.join("dst"), &mut |_| Answer::Cancel).is_none());
    }

    #[test]
    fn merge_goes_inside_and_replace_recycles_the_folder() {
        let t = tree("merge", &["src\\D\\new.txt", "src\\D\\same.txt", "src\\D\\S\\deep.txt", "dst\\D\\same.txt", "dst\\D\\S\\"]);
        let srcs = [t.0.join("src\\D")];
        let mut answers = vec![
            Answer::Pick { choice: Choice::Merge, all: false },
            // dst\D\S is a folder too: merged; same.txt is the one file asked.
            Answer::Pick { choice: Choice::Merge, all: false },
            Answer::Pick { choice: Choice::Replace, all: false },
        ]
        .into_iter();
        let mut kinds = Vec::new();
        let plan = plan(&srcs, &t.0.join("dst"), &mut |c| {
            kinds.push(c.folders);
            answers.next().unwrap()
        })
        .unwrap();
        assert_eq!(kinds, [true, true, false]);
        assert_eq!(
            rel(&t, &plan),
            [
                ("src\\D\\S\\deep.txt".into(), "dst\\D\\S\\deep.txt".into()),
                ("src\\D\\new.txt".into(), "dst\\D\\new.txt".into()),
                ("src\\D\\same.txt".into(), "dst\\D\\same.txt".into()),
            ]
        );
        assert_eq!(plan.merged, [t.0.join("src\\D"), t.0.join("src\\D\\S")]);

        let plan = super::plan(&srcs, &t.0.join("dst"), &mut |_| Answer::Pick { choice: Choice::Replace, all: false }).unwrap();
        assert_eq!(rel(&t, &plan), [("src\\D".into(), "dst\\D".into())]);
        assert_eq!(plan.recycle, [t.0.join("dst\\D")]);
    }
}
