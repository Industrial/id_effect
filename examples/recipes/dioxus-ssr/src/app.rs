//! The Dioxus UI, compiled twice: rendered to HTML on the server (`server`) and hydrated in the
//! browser (`web`). Both builds must produce the same tree, so everything here is shared; only
//! [`load_notes`] differs.

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

/// A note, as the `Notes` RPC service returns it and the page shows it.
///
/// Shared by both builds: the server decodes it from the RPC response and serializes it into the
/// page's hydration data (serde); the browser deserializes it from there while hydrating. On the
/// server it also has an `id_effect` `Schema`, the wire schema of the RPC procedures.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(id_effect::Schema))]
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

/// The page: the notes from the RPC service (resolved before the HTML is sent) and a counter
/// that only works once the page is hydrated.
#[component]
pub fn App() -> Element {
  let notes = use_server_future(load_notes)?;
  let view = match notes.cloned() {
    Some(Ok(notes)) => rsx! {
      NoteList { notes }
    },
    Some(Err(reason)) => rsx! {
      p { class: "error", role: "alert", "{reason}" }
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
