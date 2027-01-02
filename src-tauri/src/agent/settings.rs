//! Settings → Agents: whether they may use PeetMail, and which accounts.

use serde::Serialize;
use tauri::{AppHandle, State};

use super::access::Access;
use super::program::{self, Program};
use super::steps;
use crate::chat::{self, AccountId};
use crate::context::Core;
use crate::db;
use crate::error::{AppError, Result};
use crate::state::AppState;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Agents {
    on: bool,
    /// They may change things, not only read.
    changes: bool,
    accounts: Vec<Account>,
    /// None while it's off.
    program: Option<Program>,
    /// It's on, but agents can't get in. Or the accounts can't be listed.
    problem: Option<String>,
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
    /// Agents may read it.
    ticked: bool,
    /// Signed in, or linked. One that isn't is here only if it's ticked, as what's on this PC can
    /// still be read.
    connected: bool,
}

#[tauri::command]
pub async fn agents(app: AppHandle) -> Result<Agents> {
    look(&Core::from(&app)).await
}

#[tauri::command]
pub async fn set_agents(app: AppHandle, on: bool) -> Result<Agents> {
    let core = Core::from(&app);
    switch(&core, on)?;
    look(&core).await
}

#[tauri::command]
pub async fn let_agents_change(app: AppHandle, on: bool) -> Result<Agents> {
    let core = Core::from(&app);
    core.state().db.with(|c| Access::let_change(c, on))?;
    look(&core).await
}

/// What they changed lately.
#[tauri::command]
pub fn agent_steps(state: State<'_, AppState>) -> Result<Vec<steps::Shown>> {
    steps::list(&state)
}

#[tauri::command]
pub fn undo_agent_step(app: AppHandle, id: i64) -> Result<steps::Undone> {
    undo(&Core::from(&app), id)
}

/// Whatever is ticked now: it's yours to undo.
fn undo(core: &Core, id: i64) -> Result<steps::Undone> {
    let (undone, accounts) = core.state().db.with(|c| {
        let tx = c.transaction()?;
        let accounts = steps::accounts_of(&tx, id)?;
        let undone = steps::undo_in(&tx, id)?.ok_or_else(|| AppError::Other("That's too long ago to undo.".into()))?;
        tx.commit()?;
        Ok((undone, accounts))
    })?;
    crate::ops::triage::changed(core, accounts);
    steps::tell(core, None);
    Ok(undone)
}

#[tauri::command]
pub async fn tick_agents(app: AppHandle, id: String, on: bool) -> Result<Agents> {
    let core = Core::from(&app);
    tick(core.state(), &id, on)?;
    look(&core).await
}

async fn look(core: &Core) -> Result<Agents> {
    let state = core.state();
    let mut problem = super::refresh(core).err().map(|e| format!("Agents can't reach PeetMail: {e}"));
    // Whether it's on is said in any case, as it can have been changed just now.
    let accounts = accounts(state).await.unwrap_or_else(|e| {
        problem = Some(format!("Your accounts can't be listed: {e}"));
        Vec::new()
    });
    // After those, which can take a while: whether it's on now.
    let program = program::settle(state);
    let (on, changes) = state.db.with(|c| Ok((Access::is_on(c)?, Access::may_change(c)?)))?;
    Ok(Agents { on, changes, accounts, program, problem })
}

/// The ones to tick, and every one that is ticked, whether it can be reached now or not.
async fn accounts(state: &AppState) -> Result<Vec<Account>> {
    let mails = state.db.with(|c| db::list_accounts(c))?;
    // Teams' take the saved sign-ins, which can be out of reach. The phones' are there all the same.
    let chats = match chat::accounts(state).await {
        Ok(all) => all,
        Err(e) => {
            log::warn!("agents: which accounts have Teams: {e}");
            chat::phone_accounts(state)?
        }
    };
    let granted = Access::granted(state)?;
    let granted_chats = granted.chats(None).map_err(|e| AppError::Other(e.message))?;
    let may_read = |id: AccountId| granted_chats.iter().any(|g| g.id == id);
    let chat = |id: AccountId, name: String, connected| {
        let (named, ticked) = (id.to_string(), may_read(id));
        Account { kind: named.split(':').next().unwrap_or_default().into(), id: named, name, shared: false, ticked, connected }
    };
    let mut all: Vec<Account> = mails
        .into_iter()
        .map(|a| Account { id: format!("mail:{}", a.id), kind: "mail".into(), name: a.email, shared: a.shared_via.is_some(), ticked: granted.allows_mail(a.id), connected: true })
        .collect();
    // A ticked one that isn't among them is a Teams account, which the store knows by its address.
    let missing: Vec<_> = granted_chats.iter().filter(|g| !chats.iter().any(|a| a.id == g.id)).map(|g| chat(g.id, g.acct.clone(), false)).collect();
    all.extend(chats.into_iter().filter(|a| a.connected || may_read(a.id)).map(|a| chat(a.id, a.name, a.connected)));
    all.extend(missing);
    Ok(all)
}

fn switch(core: &Core, on: bool) -> Result<()> {
    let state = core.state();
    state.db.with(|c| Access::switch(c, on))?;
    let refreshed = super::refresh(core);
    if let Err(e) = refreshed {
        if !on {
            // Nobody gets in, and that's what was asked for.
            log::warn!("agents: {e}");
            return Ok(());
        }
        // It says on only when agents get in.
        state.db.with(|c| Access::switch(c, false))?;
        return Err(AppError::Other(format!("Agents can't be let in: {e}")));
    }
    Ok(())
}

fn tick(state: &AppState, id: &str, on: bool) -> Result<()> {
    let gone = || AppError::Other("That account isn't here any more.".into());
    match id.strip_prefix("mail:") {
        Some(number) => state.db.with(|c| {
            let number: i64 = number.parse().map_err(|_| gone())?;
            if on && !db::list_accounts(c)?.iter().any(|a| a.id == number) {
                return Err(gone());
            }
            Access::tick_mail(c, number, on)
        }),
        None => {
            let account: AccountId = id.parse()?;
            let acct = if on { Some(account.key(state).map_err(|_| gone())?) } else { None };
            state.db.with(|c| Access::tick_chat(c, account, acct.as_deref()))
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

    #[tokio::test]
    async fn every_account_agents_may_read_has_a_box_to_untick() {
        let (core, a, b) = with_accounts();
        let state = core.state();
        let (mail, teams) = (format!("mail:{a}"), format!("teams:{a}"));
        let shown = async || accounts(state).await.unwrap().into_iter().map(|a| (a.id, a.ticked, a.connected)).collect::<Vec<_>>();
        // Nobody signed in to Teams, so it isn't one to tick.
        assert_eq!(shown().await, [(mail.clone(), false, true), (format!("mail:{b}"), false, true)]);
        // It was ticked before its sign-in went, and its chats are still here.
        tick(state, &teams, true).unwrap();
        tick(state, &mail, true).unwrap();
        assert_eq!(shown().await, [(mail, true, true), (format!("mail:{b}"), false, true), (teams.clone(), true, false)]);
        let all = accounts(state).await.unwrap();
        assert_eq!((all[2].name.as_str(), all[2].kind.as_str()), ("ana@x.com", "teams"));
        tick(state, &teams, false).unwrap();
        assert_eq!(shown().await.len(), 2);
    }
}
