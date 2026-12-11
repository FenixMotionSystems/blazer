// The models starred in the web's model chip, kept on the server.
//
// 09-12 (decision 5.3). The star used to write a list into the browser that
// starred it (`localStorage.blazer.modelFavorites`), so the same person on a
// phone or on a second computer saw no favourites at all. The favourites are
// not a property of a browser — they are the models this person picks again and
// again — and the server is what every device shares. The pair a chat runs on
// moved there in lote 192 for the same reason.
//
// The browser's copy is a cache now: it paints the chip before this answers, and
// the first answer replaces it. When the server has none and a browser does, the
// browser's list is uploaded once — that is the migration, and it is why the
// answer says `stored`: "nobody has starred anything yet" and "the list is
// empty" cannot be the same answer, or a second device would re-upload a list
// the person had already cleared.
//
// The value lives in a writable JSON store beside `providers.json`, on the same
// overlay pattern as the coauthor switch (`coauthor_settings`), so nothing here
// writes `server.toml` and a change lands on the next answer instead of needing
// a restart.

use std::path::{Path, PathBuf};

use axum::{response::IntoResponse, Json};
use serde::{Deserialize, Serialize};
use serde_json::json;

/// One starred model: the same pair the chat names, provider and model.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FavoriteModel {
    pub provider: String,
    pub model: String,
}

/// What the store file holds.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModelFavoritesStore {
    #[serde(default)]
    pub favorites: Vec<FavoriteModel>,
}

/// What the chat is told: the list, and whether anybody has ever starred
/// something. `stored: false` is the invitation to upload what the browser has.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ModelFavoritesAnswer {
    pub favorites: Vec<FavoriteModel>,
    pub stored: bool,
}

/// A list can only be so long before it stops being a menu. The cap is a guard
/// against a client that appends forever, not a product limit: it is far above
/// what a person stars.
const MAX_FAVORITES: usize = 100;

/// What actually gets written: trimmed, without blanks, without repeats, and in
/// the order the person starred them. A provider or model that does not exist is
/// kept — it may be a provider that is switched off today, and the chip already
/// knows to hide what it cannot use.
pub fn sane_favorites(list: Vec<FavoriteModel>) -> Vec<FavoriteModel> {
    let mut out: Vec<FavoriteModel> = Vec::new();
    for entry in list {
        let provider = entry.provider.trim();
        let model = entry.model.trim();
        if provider.is_empty() || model.is_empty() {
            continue;
        }
        let favorite = FavoriteModel {
            provider: provider.to_string(),
            model: model.to_string(),
        };
        if out.contains(&favorite) {
            continue;
        }
        out.push(favorite);
        if out.len() == MAX_FAVORITES {
            break;
        }
    }
    out
}

/// Read the store, and say whether it exists at all. A file that cannot be read
/// as one is *not* stored: the person would rather see their browser's list come
/// back than an empty chip nobody asked for.
pub fn load_store_at(path: &Path) -> (ModelFavoritesStore, bool) {
    let Ok(text) = std::fs::read_to_string(path) else {
        return (ModelFavoritesStore::default(), false);
    };
    match serde_json::from_str::<ModelFavoritesStore>(&text) {
        Ok(store) => (store, true),
        Err(_) => (ModelFavoritesStore::default(), false),
    }
}

/// Write the store, whole. Temporary file then rename, so a reader never sees
/// half a list.
pub fn save_store_at(path: &Path, store: &ModelFavoritesStore) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let text = serde_json::to_string_pretty(store).map_err(std::io::Error::other)?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)
}

fn store_path() -> Option<PathBuf> {
    blazer_common::llm::writable_model_favorites_path()
}

/// GET /api/model-favorites — the list every device shares.
pub async fn get_handler() -> impl IntoResponse {
    let (store, stored) = store_path()
        .map(|path| load_store_at(&path))
        .unwrap_or_default();
    Json(ModelFavoritesAnswer {
        favorites: store.favorites,
        stored,
    })
}

#[derive(Debug, Deserialize)]
pub struct ModelFavoritesBody {
    #[serde(default)]
    pub favorites: Vec<FavoriteModel>,
}

/// PUT /api/model-favorites — replace the list. The answer is what the server
/// holds afterwards, never what was asked for: a write that dropped something
/// must not leave the chip showing it.
pub async fn put_handler(Json(body): Json<ModelFavoritesBody>) -> impl IntoResponse {
    let favorites = sane_favorites(body.favorites);
    let Some(path) = store_path() else {
        return (
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": "no writable config directory" })),
        )
            .into_response();
    };
    let store = ModelFavoritesStore { favorites };
    match save_store_at(&path, &store) {
        Ok(()) => Json(ModelFavoritesAnswer {
            favorites: store.favorites,
            stored: true,
        })
        .into_response(),
        Err(error) => (
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": error.to_string(), "favorites": store.favorites })),
        )
            .into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn favorite(provider: &str, model: &str) -> FavoriteModel {
        FavoriteModel {
            provider: provider.to_string(),
            model: model.to_string(),
        }
    }

    /// The list keeps the order the person starred, trims what a client sent
    /// with spaces, drops the blanks and the repeats. A repeat would paint the
    /// same row twice in the chip's menu.
    #[test]
    fn the_list_is_trimmed_deduped_and_keeps_its_order() {
        let sane = sane_favorites(vec![
            favorite(" openrouter ", " ember "),
            favorite("", "nada"),
            favorite("local", "  "),
            favorite("openrouter", "ember"),
            favorite("local", "ornith"),
        ]);
        assert_eq!(
            sane,
            vec![favorite("openrouter", "ember"), favorite("local", "ornith")]
        );
    }

    /// A provider that is switched off today is still a favourite: the star is
    /// the person's, and the chip hides what it cannot use without forgetting it.
    #[test]
    fn a_model_of_a_provider_that_is_off_is_still_a_favourite() {
        let sane = sane_favorites(vec![favorite("apagado", "modelo")]);
        assert_eq!(sane, vec![favorite("apagado", "modelo")]);
    }

    #[test]
    fn the_list_stops_growing_at_the_cap() {
        let long = (0..MAX_FAVORITES + 5)
            .map(|i| favorite("p", &format!("m{i}")))
            .collect();
        assert_eq!(sane_favorites(long).len(), MAX_FAVORITES);
    }

    /// The store round-trips and an unreadable one is "nobody has starred
    /// anything", the answer that lets the browser upload its list instead of
    /// losing it to a broken file.
    #[test]
    fn the_store_round_trips_and_a_broken_one_is_not_stored() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model-favorites.json");
        assert_eq!(load_store_at(&path), (ModelFavoritesStore::default(), false));

        let store = ModelFavoritesStore {
            favorites: vec![favorite("local", "ornith")],
        };
        save_store_at(&path, &store).unwrap();
        assert_eq!(load_store_at(&path), (store, true));

        std::fs::write(&path, "no es json").unwrap();
        assert_eq!(load_store_at(&path), (ModelFavoritesStore::default(), false));
    }

    /// An empty list that was written on purpose IS stored: the person cleared
    /// their stars on one device, and a second device must not bring them back
    /// from its cache.
    #[test]
    fn an_empty_list_written_on_purpose_is_stored() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model-favorites.json");
        save_store_at(&path, &ModelFavoritesStore::default()).unwrap();
        assert_eq!(load_store_at(&path), (ModelFavoritesStore::default(), true));
    }
}
