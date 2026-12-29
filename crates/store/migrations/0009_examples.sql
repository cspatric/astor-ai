-- What the examples that messages are compared with mean to a small model, to
-- choose who answers. Reading them again would take seconds.
create table examples (
    model  text not null,
    -- What the model was told that they are for.
    task   text not null,
    text   text not null,
    vector real[] not null,
    primary key (model, task, text)
);
