use leptos::prelude::*;
use serde_json::Value;

use crate::ui::Sheet;

#[derive(Clone)]
pub(super) struct Ask {
    pub(super) text: String,
    pub(super) button: &'static str,
    pub(super) url: String,
    pub(super) body: Option<Value>,
}

#[component]
pub(super) fn ConfirmSheet(ask: RwSignal<Option<Ask>>, go: Callback<Ask>) -> impl IntoView {
    let open = RwSignal::new(false);
    Effect::new(move |_| open.set(ask.with(Option::is_some)));
    Effect::new(move |_| {
        if !open.get() && ask.with_untracked(Option::is_some) {
            ask.set(None);
        }
    });
    let confirm = move || {
        let Some(a) = ask.get_untracked() else { return };
        ask.set(None);
        go.run(a);
    };
    view! {
        <Sheet open=open title="Please confirm">
            {move || {
                ask.get()
                    .map(|a| {
                        view! {
                            <p>{a.text}</p>
                            <div class="btns">
                                <button class="btn ghost" type="button" on:click=move |_| ask.set(None)>
                                    "Cancel"
                                </button>
                                <button class="btn" type="button" on:click=move |_| confirm()>
                                    {a.button}
                                </button>
                            </div>
                        }
                    })
            }}
        </Sheet>
    }
}
