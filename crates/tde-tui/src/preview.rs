//! The project preview (decision 27): a VCS summary, then the head of the README.
//!
//! The portal draws it in the pane beside the results when the row under the cursor
//! is a project. It asks a [`Previews`] source, which runs `git` or `jj` and reads
//! the README, and keeps each answer for as long as the portal is open, so moving
//! over a row again costs nothing and a redraw never touches the disk.

use std::collections::HashMap;

use tde_core::{ProjectPreview, Vcs, VcsSummary};

/// Where previews come from.
pub trait Previews {
    /// The preview of the project directory at `path`.
    fn project(&self, path: &str) -> ProjectPreview;
}

/// [`Previews`] plus `Debug`, so [`crate::Portal`] can derive it.
pub trait PreviewsDebug: Previews + std::fmt::Debug {}
impl<T: Previews + std::fmt::Debug> PreviewsDebug for T {}

/// Invented previews for `--fake`: the same for every project, from its directory name.
#[derive(Debug, Clone, Copy, Default)]
pub struct SamplePreviews;

impl Previews for SamplePreviews {
    fn project(&self, path: &str) -> ProjectPreview {
        let name = path.rsplit('/').next().unwrap_or(path);
        ProjectPreview {
            vcs: Some(VcsSummary {
                vcs: Vcs::Git,
                branch: Some("main".to_owned()),
                ahead: Some(2),
                behind: Some(0),
                changes: 3,
            }),
            readme: vec![
                format!("# {name}"),
                String::new(),
                "A sample project for the screenshots.".to_owned(),
                String::new(),
                "## Build".to_owned(),
                "Run the tests, then the linter.".to_owned(),
            ],
        }
    }
}

/// The source and what it has answered.
#[derive(Debug, Default)]
pub struct PreviewState {
    source: Option<Box<dyn PreviewsDebug>>,
    cache: HashMap<String, ProjectPreview>,
}

impl PreviewState {
    /// With a source.
    pub fn with(source: impl Previews + std::fmt::Debug + 'static) -> Self {
        Self {
            source: Some(Box::new(source)),
            cache: HashMap::new(),
        }
    }

    /// The preview of `path`, asking the source the first time. `None` with no source.
    pub fn get(&mut self, path: &str) -> Option<&ProjectPreview> {
        let source = self.source.as_ref()?;
        Some(
            self.cache
                .entry(path.to_owned())
                .or_insert_with(|| source.project(path)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;

    #[derive(Debug)]
    struct Counting(Rc<Cell<u32>>);
    impl Previews for Counting {
        fn project(&self, _: &str) -> ProjectPreview {
            self.0.set(self.0.get() + 1);
            ProjectPreview::default()
        }
    }

    #[test]
    fn a_path_is_asked_once() {
        let n = Rc::new(Cell::new(0));
        let mut s = PreviewState::with(Counting(n.clone()));
        s.get("/path/to/a");
        s.get("/path/to/a");
        s.get("/path/to/b");
        assert_eq!(n.get(), 2);
    }

    #[test]
    fn no_source_is_no_preview() {
        assert!(PreviewState::default().get("/path/to/a").is_none());
    }

    #[test]
    fn the_sample_names_the_directory() {
        let p = SamplePreviews.project("/path/to/src/api");
        assert_eq!(p.readme[0], "# api");
        assert_eq!(p.vcs.expect("summary").line(), "main · ↑2 ↓0 · 3 changed");
    }
}
