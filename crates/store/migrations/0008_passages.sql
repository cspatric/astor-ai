-- What was said in each conversation, cut in passages, to be found by their words
-- and by what they mean.
create table passages (
    id              bigint generated always as identity primary key,
    conversation_id uuid not null references conversations (id) on delete cascade,
    -- The one with the question. Messages only go away with their conversation.
    message_id      uuid not null,
    asked           text not null,
    said            text not null,
    -- Those of the title too, folded, with a space before each one.
    words           text not null,
    -- What it means to a model, once one has read it.
    vector          real[],
    model           text,
    check ((vector is null) = (model is null))
);

create index passages_by_conversation on passages (conversation_id);

-- The last message and the title that the conversation had when it was cut.
alter table conversations add column cut_as text;

-- The same for what is known about the user, to choose what a conversation is told.
alter table memories
    add column vector real[],
    add column model text,
    add check ((vector is null) = (model is null));
