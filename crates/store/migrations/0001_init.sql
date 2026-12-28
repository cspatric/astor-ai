create extension if not exists pg_trgm;

create table conversations (
    id               uuid primary key,
    title            text        not null,
    titled_by_user   boolean     not null default false,
    model            text        not null,
    workspace        text        not null,
    mode             text        not null check (mode in ('plan', 'ask', 'accept_edits', 'auto')),
    allowed_commands jsonb       not null default '[]',
    active_leaf_id   uuid,
    compaction       jsonb,
    -- Unguessable path segment for previews, so no other site can read them.
    preview_token    uuid        not null unique,
    pinned           boolean     not null default false,
    created_at       timestamptz not null default now(),
    updated_at       timestamptz not null default now()
);

create index conversations_recent on conversations (pinned desc, updated_at desc);
create index conversations_title on conversations using gin (lower(title) gin_trgm_ops);

create table runs (
    id              uuid primary key,
    conversation_id uuid        not null references conversations (id) on delete cascade,
    status          text        not null
        check (status in ('running', 'completed', 'failed', 'cancelled', 'interrupted')),
    error           text,
    started_at      timestamptz not null default now(),
    finished_at     timestamptz
);

-- Two answers being written into one conversation would corrupt its thread.
create unique index one_run_per_conversation on runs (conversation_id) where status = 'running';
create index runs_by_conversation on runs (conversation_id, started_at desc);

-- A tree: editing a message or asking again adds a sibling, never overwrites.
create table messages (
    id              uuid primary key,
    conversation_id uuid        not null references conversations (id) on delete cascade,
    parent_id       uuid references messages (id) on delete cascade,
    run_id          uuid references runs (id) on delete set null,
    role            text        not null check (role in ('user', 'assistant')),
    content         jsonb       not null,
    raw             text,
    context         text,
    search_text     text        not null default '',
    model           text,
    stop_reason     text,
    input_tokens    integer,
    cached_tokens   integer,
    output_tokens   integer,
    duration_ms     integer,
    created_at      timestamptz not null default now()
);

create index messages_by_conversation on messages (conversation_id, id);
create index messages_by_parent on messages (parent_id);
create index messages_search on messages using gin (search_text gin_trgm_ops);

alter table conversations
    add foreign key (active_leaf_id) references messages (id) on delete set null deferrable initially deferred;

create table file_changes (
    id              uuid primary key,
    conversation_id uuid        not null references conversations (id) on delete cascade,
    tool_use_id     text        not null,
    workspace       text        not null,
    path            text        not null,
    kind            text        not null check (kind in ('create', 'update', 'delete')),
    before          bytea,
    after           bytea,
    added           integer     not null,
    removed         integer     not null,
    created_at      timestamptz not null default now(),
    reverted_at     timestamptz
);

create index file_changes_by_conversation on file_changes (conversation_id, created_at);

create table settings (
    id   boolean primary key default true check (id),
    data jsonb not null
);
