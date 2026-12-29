-- What the guardrails declined, stopped, or had the user asked about.
create table guardrail_events (
    id              uuid primary key,
    conversation_id uuid references conversations (id) on delete cascade,
    stage           text not null check (stage in ('input', 'output', 'action')),
    category        text not null,
    outcome         text not null check (outcome in ('blocked', 'asked')),
    source          text not null check (source in ('rule', 'classifier')),
    -- Without it when it is better not kept.
    excerpt         text,
    created_at      timestamptz not null default now()
);

create index guardrail_events_by_conversation on guardrail_events (conversation_id);
