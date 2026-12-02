//! The Dioxus UI, compiled twice: rendered to HTML on the server (`server`) and hydrated in the
//! browser (`web`). Both builds must produce the same tree, so everything here is shared; only
//! [`load_notes`] (server) and [`refresh_notes`] (browser) differ.

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

/// A note, as the `Notes` RPC service returns it and the page shows it.
///
/// Shared by both builds: the server decodes it from the RPC response and serializes it into the
/// page's hydration data (serde); the browser deserializes it from there while hydrating, and
/// from `NotesFeed.notes` when the page is refreshed. Its `id_effect` `Schema` is the wire schema
/// of the RPC procedures, in both builds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, id_effect::Schema)]
pub struct Note {
  /// Assigned by the service, increasing.
  pub id: i64,
  /// What the note says (untrusted text: Dioxus escapes it when rendering).
  pub title: String,
}

/// What the page shows: the notes, or a message saying why they are missing.
pub type NotesView = Result<Vec<Note>, String>;

/// Shown when the RPC call fails; the reason itself stays in the server log.
pub const NOTES_UNAVAILABLE: &str = "The notes service is unavailable right now.";

/// Load the notes for this render (server): through the generated RPC client that
/// [`crate::server`] provides as root context. This is a `use_server_future`, not a Dioxus server
/// function: it runs while the server renders, and its result travels in the page.
#[cfg(feature = "server")]
fn load_notes() -> impl std::future::Future<Output = NotesView> + 'static {
  // Read the context synchronously, while the component's scope is current.
  let api = try_consume_context::<crate::server::NotesApi>();
  async move {
    match api {
      Some(api) => api.list().await,
      None => Err(NOTES_UNAVAILABLE.to_owned()),
    }
  }
}

/// Load the notes (browser): never called while hydrating — the server's result travels in the
/// page's hydration data — and nothing in the page asks for a reload.
#[cfg(not(feature = "server"))]
async fn load_notes() -> NotesView {
  Err(NOTES_UNAVAILABLE.to_owned())
}

/// Reload the notes (browser, on "Refresh notes"): `NotesFeed.notes` through the generated
/// client over `fetch`, run as an `Effect` on the `id_effect_wasm` runtime
/// (`crate::feed::fetch_notes`).
#[cfg(feature = "web")]
async fn refresh_notes() -> NotesView {
  crate::feed::fetch_notes().await
}

/// Reload the notes (server): never called, since event handlers run only in the browser.
#[cfg(not(feature = "web"))]
async fn refresh_notes() -> NotesView {
  Err(NOTES_UNAVAILABLE.to_owned())
}

/// The page: the notes from the RPC service (resolved before the HTML is sent), a button that
/// reloads them from the browser through the `NotesFeed` service, and a counter that only works
/// once the page is hydrated.
#[component]
pub fn App() -> Element {
  let notes = use_server_future(load_notes)?;
  // `None` until the browser reloads the notes, so both builds render the server's data first.
  let mut refreshed = use_signal(|| None::<NotesView>);
  let shown = refreshed().or_else(|| notes.cloned());
  let view = match shown {
    Some(Ok(notes)) => rsx! {
      NoteList { notes }
    },
    Some(Err(reason)) => rsx! {
      p { class: "error", role: "alert", {reason} }
    },
    None => rsx! {
      p { "Loading notes…" }
    },
  };
  rsx! {
    main {
      h1 { "Notes" }
      p { class: "lead",
        "Rendered on the server by Dioxus with data from an id_effect RPC service, then hydrated in the browser."
      }
      {view}
      button {
        id: "refresh",
        r#type: "button",
        onclick: move |_| {
            spawn(async move {
                refreshed.set(Some(refresh_notes().await));
            });
        },
        "Refresh notes"
      }
      Counter {}
    }
  }
}

/// The notes as a list (or a line saying there are none).
#[component]
pub fn NoteList(
  /// The notes to show, in order.
  notes: Vec<Note>,
) -> Element {
  if notes.is_empty() {
    return rsx! {
      p { id: "notes-empty", "No notes yet." }
    };
  }
  rsx! {
    ul { id: "notes",
      for note in notes {
        li { key: "{note.id}", "data-id": "{note.id}", "{note.title}" }
      }
    }
  }
}

/// A button counting its clicks: server-rendered as "Clicked 0 times", interactive only after
/// hydration — the visible proof that the wasm half attached.
#[component]
pub fn Counter() -> Element {
  let mut count = use_signal(|| 0u32);
  rsx! {
    button { id: "counter", r#type: "button", onclick: move |_| count += 1, "Clicked {count} times" }
  }
}
