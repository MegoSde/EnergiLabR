CREATE TABLE IF NOT EXISTS public.device_config (
	id serial4 NOT NULL,
	device_type text NOT NULL,
	"name" text NOT NULL,
	slug text NOT NULL,
	ip text DEFAULT ''::text NULL,
	setup jsonb DEFAULT '{}'::jsonb NOT NULL,
	measurements jsonb NULL,
	enabled bool DEFAULT false NOT NULL,
	CONSTRAINT device_config_name_key UNIQUE (name),
	CONSTRAINT device_config_pkey PRIMARY KEY (id),
	CONSTRAINT device_config_slug_key UNIQUE (slug)
);

CREATE TABLE public.test_measurement_config (
	id serial4 NOT NULL,
	active bool DEFAULT true NULL,
	created_at timestamp DEFAULT now() NULL,
	CONSTRAINT test_measurement_config_pkey PRIMARY KEY (id)
);

-- Table Triggers

create trigger trg_single_active_config after
insert
    or
update
    on
    public.test_measurement_config for each row execute function ensure_single_active_measurement_config();

CREATE TABLE IF NOT EXISTS public.test_sessions (
	id serial4 NOT NULL,
	"name" text NOT NULL,
	start_time timestamp NOT NULL,
	end_time timestamp NULL,
	config_id int4 NULL,
	summary jsonb NULL,
	slug text NULL,
	CONSTRAINT test_sessions_pkey PRIMARY KEY (id),
	CONSTRAINT test_sessions_slug_key UNIQUE (slug),
	CONSTRAINT test_sessions_config_id_fkey FOREIGN KEY (config_id) REFERENCES public.test_measurement_config(id)
);

-- Table Triggers
create trigger trg_update_summary_on_session_change after
update
    on
    public.test_sessions for each row execute function trg_refresh_summary_from_test_sessions();
create trigger trg_set_initial_slug before
insert
    on
    public.test_sessions for each row execute function set_initial_slug();
create trigger trg_update_slug_on_name_change before
update
    on
    public.test_sessions for each row execute function set_slug_on_name_change();
create trigger trg_ensure_slug_unique after
insert
    or
update
    on
    public.test_sessions for each row execute function ensure_slug_unique();

CREATE TABLE IF NOT EXISTS public.measurements (
	id serial4 NOT NULL,
	session_id int4 NULL,
	"timestamp" timestamp NOT NULL,
	"source" text NOT NULL,
	"key" text NOT NULL,
	value float8 NOT NULL,
	CONSTRAINT measurements_pkey PRIMARY KEY (id),
	CONSTRAINT measurements_session_id_fkey FOREIGN KEY (session_id) REFERENCES public.test_sessions(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS public.compressed_measurements (
	id serial4 NOT NULL,
	session_id int4 NULL,
	"from" timestamp NOT NULL,
	"to" timestamp NOT NULL,
	"source" text NOT NULL,
	"key" text NOT NULL,
	value float8 NOT NULL,
	CONSTRAINT compressed_measurements_pkey PRIMARY KEY (id),
	CONSTRAINT compressed_measurements_session_id_fkey FOREIGN KEY (session_id) REFERENCES public.test_sessions(id) ON DELETE CASCADE
);

CREATE OR REPLACE FUNCTION public.compress_measurements(p_session_id integer)
 RETURNS void
 LANGUAGE plpgsql
AS $function$
DECLARE
  entry RECORD;
  current_value float8;
  prev_key text;
  prev_source text;
  prev_ts timestamp;
  start_ts timestamp;
  threshold FLOAT8 := 0.1;
BEGIN
  DELETE FROM compressed_measurements where session_id=p_session_id;

  FOR entry IN
    SELECT key, value, source, timestamp FROM measurements where key IN ('apower', 'cpu') and session_id=p_session_id ORDER BY key, source, timestamp
  LOOP
    IF current_value IS NULL THEN
      current_value := entry.value;
      start_ts := entry.timestamp;
      prev_key := entry.key;
      prev_source := entry.source;
    ELSIF prev_source != entry.source OR prev_key != entry.key OR entry.value NOT BETWEEN current_value - threshold AND current_value + threshold THEN
      INSERT INTO compressed_measurements(session_id, "from", "to", source, key, value) VALUES (p_session_id, start_ts, prev_ts, prev_source, prev_key, current_value);
      current_value := entry.value;
      start_ts := entry.timestamp;
      prev_key := entry.key;
      prev_source := entry.source;
    END IF;
    
    prev_ts := entry.timestamp;
  END LOOP;

  if current_value IS NOT NULL THEN
    INSERT INTO compressed_measurements(session_id, "from", "to", source, key, value) VALUES (p_session_id, start_ts, prev_ts, prev_source, prev_key, current_value);
  END IF;
END;
$function$
;

CREATE TABLE IF NOT EXISTS public.test_measurement_entry (
	id serial4 NOT NULL,
	config_id int4 NOT NULL,
	alias text NOT NULL,
	"source" text NOT NULL,
	"key" text NOT NULL,
	CONSTRAINT test_measurement_entry_config_id_alias_key UNIQUE (config_id, alias),
	CONSTRAINT test_measurement_entry_pkey PRIMARY KEY (id),
	CONSTRAINT test_measurement_entry_config_id_fkey FOREIGN KEY (config_id) REFERENCES public.test_measurement_config(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS public.test_states (
	id serial4 NOT NULL,
	session_id int4 NULL,
	"name" text NOT NULL,
	start_time timestamp NOT NULL,
	end_time timestamp NULL,
	CONSTRAINT test_states_pkey PRIMARY KEY (id),
	CONSTRAINT test_states_session_id_fkey FOREIGN KEY (session_id) REFERENCES public.test_sessions(id) ON DELETE CASCADE
);

CREATE OR REPLACE VIEW public.current_test_state
AS SELECT test_id,
    test_name,
    test_start,
    state_name,
    state_start
   FROM ( SELECT s.id AS test_id,
            s.name AS test_name,
            s.start_time AS test_start,
            st.name AS state_name,
            st.start_time AS state_start
           FROM test_sessions s
             JOIN test_states st ON st.session_id = s.id
          WHERE s.end_time IS NULL AND st.end_time IS NULL
          ORDER BY s.start_time DESC
         LIMIT 1) active;

CREATE OR REPLACE VIEW public.tests_overview
AS SELECT slug,
    id AS test_id,
    name,
    start_time AS start_ts,
    end_time AS end_ts,
    to_char(start_time, 'YYYY-MM-DD HH24:MI:SS'::text) AS start_time,
    EXTRACT(epoch FROM end_time - start_time)::double precision AS duration_sec,
    to_char(end_time - start_time, 'HH24:MI:SS'::text) AS duration_hms,
    summary ->> 'joules'::text AS joules,
    summary ->> 'temperature'::text AS temperature
   FROM test_sessions ts;

CREATE OR REPLACE FUNCTION public.ensure_single_active_measurement_config()
 RETURNS trigger
 LANGUAGE plpgsql
AS $function$
BEGIN
  IF NEW.active THEN
    UPDATE test_measurement_config
    SET active = false
    WHERE id <> NEW.id AND active = true;
  END IF;
  RETURN NEW;
END;
$function$
;

CREATE OR REPLACE FUNCTION public.ensure_slug_unique()
 RETURNS trigger
 LANGUAGE plpgsql
AS $function$
DECLARE
  conflict_exists boolean;
BEGIN
  SELECT EXISTS (
    SELECT 1 FROM test_sessions
    WHERE slug = NEW.slug AND id <> NEW.id
  ) INTO conflict_exists;

  IF conflict_exists THEN
    UPDATE test_sessions
    SET slug = NEW.slug || '-' || NEW.id
    WHERE id = NEW.id;
  END IF;

  RETURN NULL;
END;
$function$
;

CREATE OR REPLACE FUNCTION public.insert_measurements(test_id integer, ts timestamp without time zone, measurements jsonb)
 RETURNS void
 LANGUAGE plpgsql
AS $function$
DECLARE
    kv RECORD;
    dot_pos INT;
    source TEXT;
    key TEXT;
BEGIN
    IF NOT EXISTS (SELECT 1 FROM test_sessions WHERE id = test_id AND end_time IS NULL) THEN
        RAISE EXCEPTION 'Test med id % findes ikke eller er afsluttet', test_id;
    END IF;

    FOR kv IN SELECT * FROM jsonb_each_text(measurements) LOOP
        -- Find position af første punktum
        dot_pos := position('.' IN kv.key);

        IF dot_pos = 0 THEN
            RAISE EXCEPTION 'Ugyldig måle-nøgle: % (mangler punktum)', kv.key;
        END IF;

        source := left(kv.key, dot_pos - 1);
        key := substring(kv.key FROM dot_pos + 1);

        INSERT INTO measurements(session_id, timestamp, source, key, value)
        VALUES (
            test_id,
            ts,
            source,
            key,
            kv.value::DOUBLE PRECISION
        );
    END LOOP;
END;
$function$
;

CREATE OR REPLACE FUNCTION public.set_initial_slug()
 RETURNS trigger
 LANGUAGE plpgsql
AS $function$
BEGIN
  IF NEW.slug IS NULL OR NEW.slug = '' THEN
    NEW.slug := slugify(NEW.name);
  END IF;
  RETURN NEW;
END;
$function$
;

CREATE OR REPLACE FUNCTION public.set_slug_on_name_change()
 RETURNS trigger
 LANGUAGE plpgsql
AS $function$
BEGIN
  -- Kun hvis navnet er ændret og slug ikke er manuelt ændret
  IF NEW.name IS DISTINCT FROM OLD.name AND (NEW.slug IS NULL OR NEW.slug = OLD.slug) THEN
    NEW.slug := slugify(NEW.name);
  END IF;

  RETURN NEW;
END;
$function$
;

CREATE EXTENSION IF NOT EXISTS unaccent;

CREATE OR REPLACE FUNCTION public.slugify(text)
 RETURNS text
 LANGUAGE plpgsql
 IMMUTABLE
AS $function$
BEGIN
  RETURN regexp_replace(
           regexp_replace(
             lower(unaccent($1)),
             '[^a-z0-9]+', '-', 'g'
           ),
           '(^-|-$)', '',
           'g'
         );
END;
$function$
;

CREATE OR REPLACE FUNCTION public.trg_refresh_summary_from_measurements()
 RETURNS trigger
 LANGUAGE plpgsql
AS $function$
BEGIN
  PERFORM update_test_summary(NEW.session_id);
  RETURN NEW;
END;
$function$
;

CREATE OR REPLACE FUNCTION public.trg_refresh_summary_from_test_sessions()
 RETURNS trigger
 LANGUAGE plpgsql
AS $function$
BEGIN
  IF NEW.end_time IS DISTINCT FROM OLD.end_time
     OR NEW.config_id IS DISTINCT FROM OLD.config_id THEN
    PERFORM update_test_summary(NEW.id);
  END IF;
  RETURN NEW;
END;
$function$
;

CREATE OR REPLACE FUNCTION public.update_test_state(action text, name text, ts timestamp without time zone)
 RETURNS text
 LANGUAGE plpgsql
AS $function$
DECLARE
    current_test_id INTEGER;
BEGIN
    IF action = 'start' THEN
        IF name IS NULL THEN
            RETURN 'Fejl: navn kræves til start';
        END IF;

        -- Kontrollér om der allerede findes en aktiv test
        SELECT id INTO current_test_id
        FROM test_sessions
        WHERE end_time IS NULL
        ORDER BY start_time DESC
        LIMIT 1;

        IF current_test_id IS NOT NULL THEN
            RETURN 'Fejl: en test er allerede aktiv';
        END IF;

        -- Start ny test
        INSERT INTO test_sessions(name, start_time)
        VALUES (name, ts)
        RETURNING id INTO current_test_id;

        -- Indsæt initial state "idle"
        INSERT INTO test_states(session_id, name, start_time)
        VALUES (current_test_id, 'Idle', ts);

        RETURN 'OK';

    ELSIF action = 'stop' THEN
        UPDATE test_states SET end_time = ts WHERE end_time IS NULL;
        UPDATE test_sessions SET end_time = ts WHERE end_time IS NULL;
        RETURN 'OK';

    ELSIF action = 'change' THEN
        IF name IS NULL THEN
            RETURN 'Fejl: navn kræves til state-skift';
        END IF;

        SELECT id INTO current_test_id
        FROM test_sessions
        WHERE end_time IS NULL
        ORDER BY start_time DESC
        LIMIT 1;

        IF current_test_id IS NULL THEN
            RETURN 'Fejl: ingen aktiv test';
        END IF;

        UPDATE test_states SET end_time = ts WHERE end_time IS NULL;

        INSERT INTO test_states(session_id, name, start_time)
        VALUES (current_test_id, name, ts);

        RETURN 'OK';

    ELSE
        RETURN 'Fejl: ukendt handling';
    END IF;
END;
$function$
;

CREATE OR REPLACE FUNCTION public.update_test_summary(p_session_id integer)
 RETURNS void
 LANGUAGE plpgsql
AS $function$
DECLARE
  config int;
  entry record;
  val numeric;
  json_data jsonb := '{}'::jsonb;
BEGIN
  SELECT config_id INTO config FROM test_sessions WHERE id = p_session_id;

  FOR entry IN
    SELECT alias, key, source FROM test_measurement_entry WHERE config_id = config
  LOOP
    IF entry.alias = 'joules' THEN
      SELECT CEIL(SUM(value))::int INTO val
      FROM measurements
      WHERE session_id = p_session_id AND key = entry.key AND source = entry.source;

      IF val IS NOT NULL THEN
        json_data := json_data || jsonb_build_object(entry.alias, val);
      END IF;

    ELSIF entry.alias = 'temperature' THEN
      SELECT ROUND(AVG(value)::numeric, 1) INTO val
      FROM measurements
      WHERE session_id = p_session_id AND key = entry.key AND source = entry.source;

      IF val IS NOT NULL THEN
        json_data := json_data || jsonb_build_object(entry.alias, val);
      END IF;

    ELSE
      CONTINUE;
    END IF;
  END LOOP;

  UPDATE test_sessions
  SET summary = json_data
  WHERE id = p_session_id;
END;
$function$
;

