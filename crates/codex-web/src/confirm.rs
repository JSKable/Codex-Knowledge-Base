//! A confirmation dialog for actions that are hard to undo: the person types a word (a name,
//! an email, "remove") before the button unlocks.

use leptos::prelude::*;

#[component]
pub fn TypedConfirm(
    /// Dialog heading, e.g. "Deactivate Grace Hopper?"
    title: String,
    /// What will happen, in plain words.
    body: String,
    /// What they must type to confirm.
    phrase: String,
    /// The confirm button's label, e.g. "Deactivate".
    action: String,
    on_confirm: Callback<()>,
    on_close: Callback<()>,
) -> impl IntoView {
    let typed = RwSignal::new(String::new());
    let want = phrase.trim().to_lowercase();
    let matches = Memo::new(move |_| typed.get().trim().to_lowercase() == want);
    let input = NodeRef::<leptos::html::Input>::new();
    Effect::new(move |_| {
        if let Some(i) = input.get() {
            let _ = i.focus();
        }
    });
    let go = move || {
        if matches.get_untracked() {
            on_close.run(());
            on_confirm.run(());
        }
    };
    view! {
        <div class="modal-backdrop" on:click=move |_| on_close.run(())>
            <div class="modal confirm-modal" role="alertdialog" aria-modal="true" aria-labelledby="confirm-title" on:click=|ev| ev.stop_propagation()
                on:keydown=move |ev| if ev.key() == "Escape" { on_close.run(()) }>
                <h3 id="confirm-title">{title}</h3>
                <p class="muted">{body}</p>
                <label class="field">
                    <span>"Type "<b class="confirm-phrase">{phrase.clone()}</b>" to confirm"</span>
                    <input node_ref=input class="input" autocomplete="off" spellcheck="false" prop:value=move || typed.get()
                        on:input=move |ev| typed.set(event_target_value(&ev))
                        on:keydown=move |ev| if ev.key() == "Enter" { go() }/>
                </label>
                <div class="row gap end">
                    <button class="btn ghost" on:click=move |_| on_close.run(())>"Cancel"</button>
                    <button class="btn danger" disabled=move || !matches.get() on:click=move |_| go()>{action}</button>
                </div>
            </div>
        </div>
    }
}

/// What a pending typed confirmation needs; hold one in a signal and render it with [`ConfirmHost`].
#[derive(Clone)]
pub struct Ask {
    pub title: String,
    pub body: String,
    pub phrase: String,
    pub action: String,
    pub run: Callback<()>,
}

#[component]
pub fn ConfirmHost(ask: RwSignal<Option<Ask>>) -> impl IntoView {
    move || {
        ask.get().map(|a| {
            view! { <TypedConfirm title=a.title body=a.body phrase=a.phrase action=a.action on_confirm=a.run on_close=Callback::new(move |_| ask.set(None))/> }
        })
    }
}
