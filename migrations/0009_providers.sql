alter table providers drop constraint providers_kind_check;
alter table providers
    add check (kind in ('openai', 'anthropic', 'gemini', 'azure', 'bedrock', 'openrouter', 'groq', 'mistral', 'deepseek',
                        'xai', 'together', 'fireworks', 'deepinfra', 'cerebras', 'ollama', 'custom')),
    -- Named by hand, for providers that cannot list their models. Empty means ask the provider.
    add models text[] not null default '{}';

-- Ollama had to be added as a custom endpoint until now.
update providers set kind = 'ollama' where kind = 'custom' and base_url ~ ':11434/v1$';
-- So new prices, and how much Ollama's models can read, are filled in now and not tomorrow.
update refreshes set due_at = now();
