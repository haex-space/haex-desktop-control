//! Whether an input method takes the keys, such as one for Chinese. Then keys do not write what is on them.

use std::time::Duration;

use ashpd::zbus;
use ashpd::zbus::zvariant::OwnedVariant;

/// How long the portal may take to tell a setting.
const TOLD: Duration = Duration::from_millis(500);
const SETTINGS: &str = "org.gnome.desktop.input-sources";

/// What the user can switch between, each by its kind and its name: `xkb` and `de`, `ibus` and `libpinyin`.
type Sources = Vec<(String, String)>;

/// Asks GNOME for its settings. Other desktops do not have them, and then no input method is known.
#[derive(Default)]
pub(super) struct Method {
    settings: Option<zbus::Proxy<'static>>,
}

impl Method {
    pub(super) async fn of(connection: &zbus::Connection) -> Self {
        let settings = zbus::Proxy::new_owned(
            connection.clone(),
            "org.freedesktop.portal.Desktop",
            "/org/freedesktop/portal/desktop",
            "org.freedesktop.portal.Settings",
        );
        Self {
            settings: settings.await.ok(),
        }
    }

    pub(super) async fn is_on(&self) -> bool {
        let Some(sources) = self.read::<Sources>("sources").await else {
            return false;
        };
        let last = self.read("mru-sources").await.unwrap_or_default();
        let by_window = self.read("per-window").await.unwrap_or_default();
        is_on(&sources, &last, by_window)
    }

    async fn read<T: TryFrom<OwnedVariant>>(&self, key: &str) -> Option<T> {
        let settings = self.settings.as_ref()?;
        let what = (SETTINGS, key);
        let value = settings.call::<_, _, OwnedVariant>("ReadOne", &what);
        let value = tokio::time::timeout(TOLD, value).await.ok()?.ok()?;
        value.try_into().ok()
    }
}

/// `last` are the sources by their last use. It may name some that the user has removed, and is empty before the first switch.
fn is_on(sources: &Sources, last: &Sources, by_window: bool) -> bool {
    let method = |(kind, _): &(String, String)| kind == "ibus";
    // Each window has its own then, and nobody tells which.
    if by_window {
        return sources.iter().any(method);
    }
    let now = last.iter().find(|one| sources.contains(one));
    now.or(sources.first()).is_some_and(method)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_source_used_last_counts() {
        let all = |names: &[(&str, &str)]| -> Sources {
            let owned = |(kind, name): &(&str, &str)| ((*kind).into(), (*name).into());
            names.iter().map(owned).collect()
        };
        let (german, pinyin) = (("xkb", "de"), ("ibus", "libpinyin"));
        let both = all(&[german, pinyin]);
        assert!(!is_on(&both, &all(&[]), false));
        assert!(!is_on(&both, &all(&[german, pinyin]), false));
        assert!(is_on(&both, &all(&[pinyin, german]), false));
        assert!(!is_on(&all(&[german]), &all(&[pinyin, german]), false));
        assert!(is_on(&all(&[pinyin]), &all(&[]), false));
        assert!(is_on(&both, &all(&[german, pinyin]), true));
        assert!(!is_on(&all(&[german]), &all(&[]), true));
    }
}
