-- Durable jobs, replacing Sidekiq. Claimed with FOR UPDATE SKIP LOCKED.
CREATE TABLE rsure_jobs (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  name varchar NOT NULL,
  args jsonb NOT NULL DEFAULT '{}'::jsonb,
  unique_key varchar,
  state varchar NOT NULL DEFAULT 'pending',
  run_at timestamp(6) without time zone NOT NULL DEFAULT (now() AT TIME ZONE 'utc'),
  attempts integer NOT NULL DEFAULT 0,
  last_error text,
  locked_at timestamp(6) without time zone,
  created_at timestamp(6) without time zone NOT NULL DEFAULT (now() AT TIME ZONE 'utc'),
  updated_at timestamp(6) without time zone NOT NULL DEFAULT (now() AT TIME ZONE 'utc'),
  CONSTRAINT rsure_jobs_state_check CHECK (state IN ('pending', 'running', 'done', 'failed'))
);

-- At most one pending job per key.
CREATE UNIQUE INDEX rsure_jobs_pending_unique_key_idx
  ON rsure_jobs (unique_key)
  WHERE unique_key IS NOT NULL AND state = 'pending';

CREATE INDEX rsure_jobs_due_idx ON rsure_jobs (run_at) WHERE state = 'pending';
