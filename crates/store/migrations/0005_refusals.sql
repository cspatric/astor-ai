-- Why a message stopped, when it was declined.
alter table messages add column stop_details jsonb;
