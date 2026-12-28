alter table conversations
    add column effort text not null default 'medium' check (effort in ('low', 'medium', 'high', 'max'));
