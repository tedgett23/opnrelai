alter table provider_models
    add loaded_context bigint,    -- what Ollama gave the model when it last ran, often less than it could read
    add thinking jsonb;           -- how much it can be told to think, as models::Thinking; null when not known
alter table chats add effort text;    -- how much to think; null leaves it to the model
-- So this is filled in now and not tomorrow.
update refreshes set due_at = now();
