//! Settings → Agents: whether they may use PeetMail, and which accounts.

use serde::Serialize;
use tauri::{AppHandle, State};

use super::access::Access;
use super::program::{self, Program};
use crate::chat::{self, AccountId};
use crate::context::Core;
use crate::db;
use crate::error::{AppError, Result};
use crate::state::AppState;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Agents {
    on: bool,
    accounts: Vec<Account>,
    /// None while it's off.
    program: Option<Program>,
}

/// An account that can be ticked.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    /// As agents name it: "mail:1", "teams:1".
    id: String,
    /// "mail", "teams", "whatsapp" or "signal".
    kind: String,
    name: String,
    /// A mailbox others use too.
    shared: bool,
    ticked: bool,
}

#[tauri::command]
pub async fn agents(state: State<'_, AppState>) -> Result<Agents> {
    look(&state).await
}

#[tauri::command]
pub async fn set_agents(app: AppHandle, state: State<'_, AppState>, on: bool) -> Result<Agents> {
    switch(&Core::from(&app), on)?;
    look(&state).await
}

#[tauri::command]
pub async fn tick_agents(state: State<'_, AppState>, id: String, on: bool) -> Result<Agents> {
    tick(&state, &id, on)?;
    look(&state).await
}

async fn look(state: &AppState) -> Result<Agents> {
    let (on, ticked) = state.db.with(|c| Ok((Access::is_on(c)?, Access::ticked(c)?)))?;
    let mut accounts: Vec<Account> = state
        .db
        .with(|c| db::list_accounts(c))?
        .into_iter()
        .map(|a| Account { id: format!("mail:{}", a.id), kind: "mail".into(), name: a.email, shared: a.shared_via.is_some(), ticked: false })
        .collect();
    // Teams' take the saved sign-ins, which can be out of reach. The phones' are there all the same.
    let chats = match chat::accounts(state).await {
        Ok(all) => all,
        Err(e) => {
            log::warn!("agents: which accounts have Teams: {e}");
            chat::phone_accounts(state)?
        }
    };
    for a in chats.into_iter().filter(|a| a.connected) {
        let id = a.id.to_string();
        accounts.push(Account { kind: id.split(':').next().unwrap_or_default().into(), id, name: a.name, shared: false, ticked: false });
    }
    for a in &mut accounts {
        a.ticked = ticked.iter().any(|(id, acct)| *id == a.id && acct.as_deref().is_none_or(|acct| key(state, id).is_some_and(|k| k == acct)));
    }
    Ok(Agents { on, accounts, program: on.then(|| program::put(state)) })
}

/// A chat account's key in the store, by which a tick knows it.
fn key(state: &AppState, id: &str) -> Option<String> {
    id.parse::<AccountId>().ok()?.key(state).ok()
}

fn switch(core: &Core, on: bool) -> Result<()> {
    let state = core.state();
    state.db.with(|c| Access::switch(c, on))?;
    if let Err(e) = super::refresh(core) {
        // It says on only when agents get in.
        if on {
            state.db.with(|c| Access::switch(c, false))?;
        }
        return Err(AppError::Other(format!("Agents can't be let in: {e}")));
    }
    if !on {
        program::take_away(state);
    }
    Ok(())
}

fn tick(state: &AppState, id: &str, on: bool) -> Result<()> {
    let gone = || AppError::Other("That account isn't here any more.".into());
    match id.strip_prefix("mail:") {
        Some(number) => state.db.with(|c| {
            let number: i64 = number.parse().map_err(|_| gone())?;
            if !db::list_accounts(c)?.iter().any(|a| a.id == number) {
                return Err(gone());
            }
            Access::tick_mail(c, number, on)
        }),
        None => {
            let account: AccountId = id.parse()?;
            let acct = account.key(state).map_err(|_| gone())?;
            state.db.with(|c| Access::tick_chat(c, account, on.then_some(acct.as_str())))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Db;

    fn with_accounts() -> (Core, i64, i64) {
        let state = AppState::new(Db::open_in_memory().unwrap());
        let add = |provider, email| state.db.with(|c| Ok(db::upsert_account(c, provider, email, None, b"t")?.id)).unwrap();
        let (a, b) = (add("microsoft", "ana@x.com"), add("google", "ana@gmail.com"));
        (Core::headless(state), a, b)
    }

    #[test]
    fn ticking_is_for_accounts_that_are_there_and_lasts_while_its_off() {
        let (core, a, b) = with_accounts();
        let state = core.state();
        let allowed = || Access::load(state).unwrap();
        tick(state, &format!("mail:{a}"), true).unwrap();
        assert_eq!(allowed(), None);
        // In memory there's no data folder, and so no socket.
        switch(&core, true).unwrap();
        let access = allowed().unwrap();
        assert!(access.allows_mail(a) && !access.allows_mail(b) && access.chats(None).unwrap().is_empty());
        tick(state, &format!("teams:{a}"), true).unwrap();
        tick(state, &format!("mail:{a}"), false).unwrap();
        let access = allowed().unwrap();
        assert!(!access.allows_mail(a) && access.chats(None).unwrap()[0].acct == "ana@x.com");
        switch(&core, false).unwrap();
        assert_eq!(allowed(), None);
        switch(&core, true).unwrap();
        assert_eq!(allowed().unwrap().chats(None).unwrap().len(), 1);
        tick(state, &format!("teams:{a}"), false).unwrap();
        assert!(allowed().unwrap().is_empty());
        for id in ["mail:99", "mail:x", "teams:99", "whatsapp:1", "signal:1", "nonsense", ""] {
            assert!(tick(state, id, true).is_err(), "{id}");
        }
        assert!(allowed().unwrap().is_empty());
    }
}
