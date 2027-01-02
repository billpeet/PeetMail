-- A part of an agent's step that was in a chat: its chat account, "teams:1" or "signal:2". Teams'
-- have the mail account in account_id too, and go with it.
ALTER TABLE agent_step_parts ADD COLUMN chat TEXT;
