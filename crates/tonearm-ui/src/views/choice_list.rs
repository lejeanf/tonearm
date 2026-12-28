use leptos::prelude::*;
use tonearm_proto::FilterValue;

use crate::ui::Ic;

const LONG_LIST: usize = 12;
const SHOWN: usize = 100;

pub fn choice_list(
    name: &'static str,
    all: Vec<FilterValue>,
    picked: RwSignal<Option<FilterValue>>,
    open: RwSignal<bool>,
) -> AnyView {
    let needle = RwSignal::new(String::new());
    let long = all.len() > LONG_LIST;
    view! {
        {long
            .then(|| {
                view! {
                    <div class="search">
                        <Ic n="search"/>
                        <input
                            type="search"
                            aria-label=format!("Search {}", name.to_lowercase())
                            placeholder="Search"
                            autocomplete="off"
                            spellcheck="false"
                            prop:value=move || needle.get()
                            on:input=move |e| needle.set(event_target_value(&e))
                        />
                    </div>
                }
            })}
        <ul class="actions">
            <li>
                <button
                    class="act"
                    type="button"
                    on:click=move |_| {
                        picked.set(None);
                        open.set(false);
                    }
                >
                    "Any"
                    {move || picked.with(Option::is_none).then(|| view! { <Ic n="check"/> })}
                </button>
            </li>
            {move || {
                let n = needle.get().trim().to_lowercase();
                all.iter()
                    .filter(|v| n.is_empty() || v.label.to_lowercase().contains(&n))
                    .take(SHOWN)
                    .cloned()
                    .map(|v| {
                        let label = v.label.clone();
                        let on = picked.with(|f| f.as_ref().is_some_and(|f| f.value == v.value));
                        view! {
                            <li>
                                <button
                                    class="act"
                                    type="button"
                                    on:click=move |_| {
                                        picked.set(Some(v.clone()));
                                        open.set(false);
                                    }
                                >
                                    {label}
                                    {on.then(|| view! { <Ic n="check"/> })}
                                </button>
                            </li>
                        }
                    })
                    .collect_view()
            }}
        </ul>
    }
    .into_any()
}
