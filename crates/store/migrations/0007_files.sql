-- What the user sends along with a message.
create table files (
    id              uuid primary key,
    -- Without one until the message is sent.
    conversation_id uuid references conversations (id) on delete cascade,
    filename        text        not null,
    mime_type       text        not null check (mime_type in ('image/png', 'image/jpeg')),
    data            bytea       not null,
    -- In words, for the models that cannot see.
    description     text,
    created_at      timestamptz not null default now()
);

create index files_by_conversation on files (conversation_id);
-- Pictures are compressed already.
alter table files alter column data set storage external;
