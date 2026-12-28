-- Answers are given by workers, which take them from a queue.

alter table runs drop constraint runs_status_check;
alter table runs
    add constraint runs_status_check
        check (status in ('queued', 'running', 'completed', 'failed', 'cancelled', 'interrupted')),
    add column kind text not null default 'answer' check (kind in ('answer', 'compact')),
    -- Grows with each worker that takes it. Only the latest may write.
    add column attempt integer not null default 0,
    add column cancel_requested_at timestamptz,
    -- What went wrong: a code, a sentence, and the values in it.
    add column problem jsonb;

update runs set problem = jsonb_build_object('code', 'earlier_version', 'message', error) where error is not null;
alter table runs drop column error;

drop index one_run_per_conversation;
create unique index one_run_per_conversation on runs (conversation_id) where status in ('queued', 'running');

create table jobs (
    id           uuid primary key,
    kind         text        not null,
    lane         text        not null check (lane in ('interactive', 'background')),
    payload      jsonb       not null,
    status       text        not null default 'ready' check (status in ('ready', 'running', 'dead')),
    -- When it can be taken: after its delay or, while somebody has it, when
    -- their lease ends.
    available_at timestamptz not null default now(),
    -- Grows each time it is taken.
    attempt      integer     not null default 0,
    failures     integer     not null default 0,
    max_failures integer     not null,
    unique_key   text,
    worker       text,
    -- Last sign of life of the worker.
    seen_at      timestamptz,
    last_error   text,
    created_at   timestamptz not null default now()
);

create index jobs_available on jobs (lane, available_at, id) where status <> 'dead';
create unique index jobs_waiting_once on jobs (unique_key) where status = 'ready';

-- What happened in each run, for pages to follow. Emptied a while after it ends.
create table run_events (
    run_id   uuid    not null references runs (id) on delete cascade,
    position integer not null,
    -- Kept as it was written: command output may hold what jsonb refuses.
    event    json    not null,
    primary key (run_id, position)
);

-- What became of each call that a run made, so that none happens twice.
create table tool_calls (
    run_id      uuid not null references runs (id) on delete cascade,
    tool_use_id text not null,
    decision    jsonb,
    started_at  timestamptz,
    result      jsonb,
    primary key (run_id, tool_use_id)
);

-- Titles are searched like messages: whatever the case and the accents.
alter table conversations add column search_title text not null default '';
update conversations
    set search_title = translate(lower(title), 'áàâãäéèêëíìîïóòôõöúùûüçñ', 'aaaaaeeeeiiiiooooouuuucn');
drop index conversations_title;
create index conversations_title on conversations using gin (search_title gin_trgm_ops);

-- Postgres makes no index for a foreign key. Without one, each row deleted at
-- one end reads the whole table at the other.
create index messages_by_run on messages (run_id);
create index conversations_by_leaf on conversations (active_leaf_id);
