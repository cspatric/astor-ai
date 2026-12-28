-- What is known about the user.

create table memories (
    id              uuid primary key,
    kind            text not null check (kind in ('identity', 'preference', 'work', 'project', 'setup', 'plan', 'other')),
    text            text not null check (char_length(text) between 1 and 200),
    -- The same for two texts that differ only in case, accents, and punctuation.
    signature       text not null,
    origin          text not null check (origin in ('told', 'learned')),
    -- The sentence that it was taken from, when it says more.
    evidence        text,
    conversation_id uuid references conversations (id) on delete set null,
    -- What took its place, and takes it along when it is forgotten.
    replaced_by     uuid references memories (id) on delete cascade,
    created_at      timestamptz not null default now(),
    updated_at      timestamptz not null default now(),
    check (replaced_by <> id)
);

create unique index memories_say_something_new on memories (signature) where replaced_by is null;
create index memories_replaced on memories (replaced_by) where replaced_by is not null;
create index memories_by_conversation on memories (conversation_id);

-- The parts of a message that the user pasted: somebody else's words.
alter table messages add column pasted jsonb not null default '[]';
