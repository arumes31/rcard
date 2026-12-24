--
-- PostgreSQL database dump
--

\restrict mac74BlhWZaa3U5saRNvGpl3ascrURk0MNvTueAZRWUbyIwmiWcDnQfydvYWsuL

-- Dumped from database version 18.7
-- Dumped by pg_dump version 18.7

SET statement_timeout = 0;
SET lock_timeout = 0;
SET idle_in_transaction_session_timeout = 0;
SET transaction_timeout = 0;
SET client_encoding = 'UTF8';
SET standard_conforming_strings = on;
SELECT pg_catalog.set_config('search_path', '', false);
SET check_function_bodies = false;
SET xmloption = content;
SET client_min_messages = warning;
SET row_security = off;

--
-- Name: pg_trgm; Type: EXTENSION; Schema: -; Owner: -
--

CREATE EXTENSION IF NOT EXISTS pg_trgm WITH SCHEMA public;


--
-- Name: EXTENSION pg_trgm; Type: COMMENT; Schema: -; Owner: -
--

COMMENT ON EXTENSION pg_trgm IS 'text similarity measurement and index searching based on trigrams';


SET default_tablespace = '';

SET default_table_access_method = heap;

--
-- Name: audit_logs; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.audit_logs (
    id integer NOT NULL,
    user_id text,
    action text NOT NULL,
    metadata jsonb,
    created_at timestamp with time zone DEFAULT now(),
    payload jsonb
);


--
-- Name: audit_logs_id_seq; Type: SEQUENCE; Schema: public; Owner: -
--

CREATE SEQUENCE public.audit_logs_id_seq
    AS integer
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;


--
-- Name: audit_logs_id_seq; Type: SEQUENCE OWNED BY; Schema: public; Owner: -
--

ALTER SEQUENCE public.audit_logs_id_seq OWNED BY public.audit_logs.id;


--
-- Name: badges; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.badges (
    id uuid DEFAULT gen_random_uuid() NOT NULL,
    name text NOT NULL,
    description text,
    icon_url text,
    xp_reward integer DEFAULT 0
);


--
-- Name: binders; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.binders (
    id uuid DEFAULT gen_random_uuid() NOT NULL,
    user_id uuid NOT NULL,
    name text NOT NULL,
    is_private boolean DEFAULT false,
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    description text,
    is_default boolean DEFAULT false
);


--
-- Name: card_fingerprints; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.card_fingerprints (
    image_id bigint NOT NULL,
    algorithm text NOT NULL,
    algorithm_version smallint NOT NULL,
    transform text DEFAULT 'full'::text NOT NULL,
    hash bigint NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL
);


--
-- Name: card_images; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.card_images (
    id bigint NOT NULL,
    card_id text NOT NULL,
    source_image_id text NOT NULL,
    kind text DEFAULT 'front'::text NOT NULL,
    remote_url text NOT NULL,
    local_path text,
    content_sha256 text,
    remote_etag text,
    remote_last_modified text,
    mime_type text,
    width integer,
    height integer,
    byte_size bigint,
    status text DEFAULT 'pending'::text NOT NULL,
    attempts integer DEFAULT 0 NOT NULL,
    next_attempt_at timestamp with time zone,
    lease_owner text,
    lease_until timestamp with time zone,
    last_error text,
    downloaded_at timestamp with time zone,
    first_seen_at timestamp with time zone DEFAULT now() NOT NULL,
    last_seen_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT card_images_status_check CHECK ((status = ANY (ARRAY['pending'::text, 'processing'::text, 'ready'::text, 'failed'::text, 'unavailable'::text])))
);


--
-- Name: card_images_id_seq; Type: SEQUENCE; Schema: public; Owner: -
--

CREATE SEQUENCE public.card_images_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;


--
-- Name: card_images_id_seq; Type: SEQUENCE OWNED BY; Schema: public; Owner: -
--

ALTER SEQUENCE public.card_images_id_seq OWNED BY public.card_images.id;


--
-- Name: cards; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.cards (
    id text NOT NULL,
    name text NOT NULL,
    set_name text NOT NULL,
    image_url text,
    price_usd numeric(10,2),
    price_eur numeric(10,2),
    last_updated timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    variant text DEFAULT 'Normal'::text,
    game text DEFAULT 'Pokemon'::text,
    rarity text,
    language text DEFAULT 'en'::text,
    phash bigint,
    change_24h numeric(5,2) DEFAULT 0.00,
    source_id text,
    source_card_id text,
    set_code text,
    collector_number text,
    source_updated_at timestamp with time zone,
    source_metadata jsonb DEFAULT '{}'::jsonb NOT NULL,
    catalog_active boolean DEFAULT true NOT NULL,
    first_seen_at timestamp with time zone,
    last_seen_at timestamp with time zone,
    last_seen_run_id uuid,
    superseded_by_card_id text,
    price_eur_estimated boolean DEFAULT false NOT NULL,
    price_variant text DEFAULT ''::text NOT NULL,
    price_checked_at timestamp with time zone
);


--
-- Name: COLUMN cards.price_variant; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.cards.price_variant IS 'printing the price_usd quote belongs to: empty/normal/foil/etched';


--
-- Name: COLUMN cards.price_checked_at; Type: COMMENT; Schema: public; Owner: -
--

COMMENT ON COLUMN public.cards.price_checked_at IS 'last price lookup that returned an answer (a quote or an explicit none); a provider error does not stamp it';


--
-- Name: catalog_printing_images; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.catalog_printing_images (
    printing_id text NOT NULL,
    image_id bigint NOT NULL
);


--
-- Name: catalog_printings; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.catalog_printings (
    id text NOT NULL,
    card_id text NOT NULL,
    source_id text NOT NULL,
    source_printing_id text NOT NULL,
    set_code text,
    set_name text NOT NULL,
    collector_number text,
    rarity text,
    language text NOT NULL,
    variant text DEFAULT 'Normal'::text NOT NULL,
    released_at date,
    source_metadata jsonb DEFAULT '{}'::jsonb NOT NULL,
    catalog_active boolean DEFAULT true NOT NULL,
    first_seen_at timestamp with time zone DEFAULT now() NOT NULL,
    last_seen_at timestamp with time zone DEFAULT now() NOT NULL,
    last_seen_run_id uuid
);


--
-- Name: catalog_source_state; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.catalog_source_state (
    source_id text NOT NULL,
    cursor text,
    etag text,
    last_modified text,
    upstream_version text,
    last_attempt_at timestamp with time zone,
    last_success_at timestamp with time zone,
    last_full_sync_at timestamp with time zone,
    next_sync_at timestamp with time zone,
    last_error text,
    consecutive_failures integer DEFAULT 0 NOT NULL,
    last_record_count bigint DEFAULT 0 NOT NULL,
    lease_owner text,
    lease_until timestamp with time zone,
    updated_at timestamp with time zone DEFAULT now() NOT NULL
);


--
-- Name: catalog_sources; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.catalog_sources (
    id text NOT NULL,
    game text NOT NULL,
    name text NOT NULL,
    base_url text NOT NULL,
    attribution_url text,
    coverage_note text,
    enabled boolean DEFAULT true NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL
);


--
-- Name: catalog_sync_runs; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.catalog_sync_runs (
    id uuid DEFAULT gen_random_uuid() NOT NULL,
    source_id text NOT NULL,
    mode text NOT NULL,
    status text NOT NULL,
    started_at timestamp with time zone DEFAULT now() NOT NULL,
    finished_at timestamp with time zone,
    upstream_version text,
    fetched_count bigint DEFAULT 0 NOT NULL,
    inserted_count bigint DEFAULT 0 NOT NULL,
    updated_count bigint DEFAULT 0 NOT NULL,
    deactivated_count bigint DEFAULT 0 NOT NULL,
    image_count bigint DEFAULT 0 NOT NULL,
    error text,
    CONSTRAINT catalog_sync_runs_mode_check CHECK ((mode = ANY (ARRAY['full'::text, 'incremental'::text]))),
    CONSTRAINT catalog_sync_runs_status_check CHECK ((status = ANY (ARRAY['running'::text, 'succeeded'::text, 'failed'::text, 'not_modified'::text])))
);


--
-- Name: error_cards; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.error_cards (
    id uuid DEFAULT gen_random_uuid() NOT NULL,
    card_id text NOT NULL,
    error_type text NOT NULL,
    description text,
    estimated_value_multiplier numeric(5,2) DEFAULT 1.0,
    submitted_by uuid,
    image_url text,
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP
);


--
-- Name: portfolio; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.portfolio (
    id uuid DEFAULT gen_random_uuid() NOT NULL,
    user_id uuid NOT NULL,
    card_id text NOT NULL,
    binder_id uuid,
    condition text NOT NULL,
    format text NOT NULL,
    purchase_price numeric(10,2),
    purchase_currency text DEFAULT 'USD'::text,
    added_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    variant text DEFAULT 'Normal'::text,
    grade text,
    grading_company text,
    notes text,
    is_public boolean DEFAULT false,
    custom_price numeric(12,2),
    language text DEFAULT 'en'::text,
    photo_path text,
    photo_updated_at timestamp with time zone
);


--
-- Name: portfolio_history; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.portfolio_history (
    id uuid DEFAULT gen_random_uuid() NOT NULL,
    user_id uuid NOT NULL,
    valuation numeric(15,2) NOT NULL,
    recorded_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP
);


--
-- Name: price_alerts; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.price_alerts (
    id integer NOT NULL,
    user_id text NOT NULL,
    card_id text NOT NULL,
    target_price numeric(12,2) NOT NULL,
    currency text DEFAULT 'USD'::text,
    is_active boolean DEFAULT true,
    created_at timestamp with time zone DEFAULT now()
);


--
-- Name: price_alerts_id_seq; Type: SEQUENCE; Schema: public; Owner: -
--

CREATE SEQUENCE public.price_alerts_id_seq
    AS integer
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;


--
-- Name: price_alerts_id_seq; Type: SEQUENCE OWNED BY; Schema: public; Owner: -
--

ALTER SEQUENCE public.price_alerts_id_seq OWNED BY public.price_alerts.id;


--
-- Name: price_history; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.price_history (
    id integer NOT NULL,
    card_id text NOT NULL,
    price_usd numeric(12,2),
    price_eur numeric(12,2),
    recorded_at timestamp with time zone DEFAULT now()
);


--
-- Name: price_history_id_seq; Type: SEQUENCE; Schema: public; Owner: -
--

CREATE SEQUENCE public.price_history_id_seq
    AS integer
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;


--
-- Name: price_history_id_seq; Type: SEQUENCE OWNED BY; Schema: public; Owner: -
--

ALTER SEQUENCE public.price_history_id_seq OWNED BY public.price_history.id;


--
-- Name: schema_migrations; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.schema_migrations (
    version bigint NOT NULL,
    dirty boolean NOT NULL
);


--
-- Name: user_badges; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.user_badges (
    user_id uuid NOT NULL,
    badge_id uuid NOT NULL,
    earned_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP
);


--
-- Name: users; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.users (
    id uuid DEFAULT gen_random_uuid() NOT NULL,
    email text NOT NULL,
    password_hash text NOT NULL,
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    is_verified boolean DEFAULT false,
    verification_token text,
    xp integer DEFAULT 0,
    rank_title text DEFAULT 'Novice Collector'::text,
    avatar_url text,
    last_email_sent_at timestamp with time zone,
    condition_multipliers jsonb DEFAULT '{"HP": 0.5, "LP": 0.9, "MP": 0.7, "NM": 1.0, "DMG": 0.3}'::jsonb,
    public_slug text,
    is_public_profile boolean DEFAULT false,
    mfa_secret text,
    mfa_enabled boolean DEFAULT false,
    is_admin boolean DEFAULT false,
    currency character varying(3) DEFAULT 'EUR'::character varying NOT NULL,
    session_version bigint DEFAULT 0 NOT NULL,
    verification_expires_at timestamp with time zone,
    last_heartbeat_at timestamp with time zone,
    CONSTRAINT users_currency_check CHECK (((currency)::text = ANY ((ARRAY['EUR'::character varying, 'USD'::character varying])::text[])))
);


--
-- Name: wantlist; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.wantlist (
    id uuid DEFAULT gen_random_uuid() NOT NULL,
    user_id uuid,
    card_id text NOT NULL,
    target_price numeric(12,2),
    notes text,
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP
);


--
-- Name: audit_logs id; Type: DEFAULT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.audit_logs ALTER COLUMN id SET DEFAULT nextval('public.audit_logs_id_seq'::regclass);


--
-- Name: card_images id; Type: DEFAULT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.card_images ALTER COLUMN id SET DEFAULT nextval('public.card_images_id_seq'::regclass);


--
-- Name: price_alerts id; Type: DEFAULT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.price_alerts ALTER COLUMN id SET DEFAULT nextval('public.price_alerts_id_seq'::regclass);


--
-- Name: price_history id; Type: DEFAULT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.price_history ALTER COLUMN id SET DEFAULT nextval('public.price_history_id_seq'::regclass);


--
-- Data for Name: audit_logs; Type: TABLE DATA; Schema: public; Owner: -
--

COPY public.audit_logs (id, user_id, action, metadata, created_at, payload) FROM stdin;
\.


--
-- Data for Name: badges; Type: TABLE DATA; Schema: public; Owner: -
--

COPY public.badges (id, name, description, icon_url, xp_reward) FROM stdin;
73c19178-3107-4811-9bfc-67ef3ca0a832	First Pull	Add your first card to the portfolio	/static/img/badges/first_pull.png	50
acd55170-ed42-4ebc-b9a2-d3961e299f12	Set Completionist	Complete a full master set	/static/img/badges/completionist.png	500
2c5f3b41-7fbc-4d22-bbcf-1846bee827b0	High Roller	Portfolio value exceeded $10,000	/static/img/badges/high_roller.png	1000
c63ef78a-1943-485a-9437-5e64ac53ad1b	Early Adopter	Joined during the Pokget Beta	/static/img/badges/beta.png	200
\.


--
-- Data for Name: binders; Type: TABLE DATA; Schema: public; Owner: -
--

COPY public.binders (id, user_id, name, is_private, created_at, description, is_default) FROM stdin;
00000000-0000-4000-8000-0000000000b1	00000000-0000-4000-8000-0000000000a1	Holo binder	f	2026-01-03 00:00:00+00	Shiny things	f
\.


--
-- Data for Name: card_fingerprints; Type: TABLE DATA; Schema: public; Owner: -
--

COPY public.card_fingerprints (image_id, algorithm, algorithm_version, transform, hash, created_at) FROM stdin;
\.


--
-- Data for Name: card_images; Type: TABLE DATA; Schema: public; Owner: -
--

COPY public.card_images (id, card_id, source_image_id, kind, remote_url, local_path, content_sha256, remote_etag, remote_last_modified, mime_type, width, height, byte_size, status, attempts, next_attempt_at, lease_owner, lease_until, last_error, downloaded_at, first_seen_at, last_seen_at) FROM stdin;
\.


--
-- Data for Name: cards; Type: TABLE DATA; Schema: public; Owner: -
--

COPY public.cards (id, name, set_name, image_url, price_usd, price_eur, last_updated, variant, game, rarity, language, phash, change_24h, source_id, source_card_id, set_code, collector_number, source_updated_at, source_metadata, catalog_active, first_seen_at, last_seen_at, last_seen_run_id, superseded_by_card_id, price_eur_estimated, price_variant, price_checked_at) FROM stdin;
swsh45-19	Charizard VMAX	Shining Fates	https://images.pokemontcg.io/swsh45/19_hires.png	120.50	110.00	2026-12-19 01:25:15.426215+00	Holo	pokemon	\N	en	\N	0.00	\N	\N	\N	\N	\N	{}	t	\N	\N	\N	\N	f		\N
swsh7-215	Umbreon VMAX	Evolving Skies	https://images.pokemontcg.io/swsh7/215_hires.png	650.00	600.00	2026-12-19 01:25:15.426215+00	Alt Art	pokemon	\N	en	\N	0.00	\N	\N	\N	\N	\N	{}	t	\N	\N	\N	\N	f		\N
op01-016	Nami	Romance Dawn	https://example.com/op01-016.png	15.00	14.00	2026-12-19 01:25:15.426215+00	Parallel	one_piece	\N	en	\N	0.00	\N	\N	\N	\N	\N	{}	t	\N	\N	\N	\N	f		\N
op01-120	Shanks	Romance Dawn	https://example.com/op01-120.png	250.00	230.00	2026-12-19 01:25:15.426215+00	SEC	one_piece	\N	en	\N	0.00	\N	\N	\N	\N	\N	{}	t	\N	\N	\N	\N	f		\N
\.


--
-- Data for Name: catalog_printing_images; Type: TABLE DATA; Schema: public; Owner: -
--

COPY public.catalog_printing_images (printing_id, image_id) FROM stdin;
\.


--
-- Data for Name: catalog_printings; Type: TABLE DATA; Schema: public; Owner: -
--

COPY public.catalog_printings (id, card_id, source_id, source_printing_id, set_code, set_name, collector_number, rarity, language, variant, released_at, source_metadata, catalog_active, first_seen_at, last_seen_at, last_seen_run_id) FROM stdin;
\.


--
-- Data for Name: catalog_source_state; Type: TABLE DATA; Schema: public; Owner: -
--

COPY public.catalog_source_state (source_id, cursor, etag, last_modified, upstream_version, last_attempt_at, last_success_at, last_full_sync_at, next_sync_at, last_error, consecutive_failures, last_record_count, lease_owner, lease_until, updated_at) FROM stdin;
tcgdex	\N	\N	\N	\N	\N	\N	\N	\N	\N	0	0	\N	\N	2026-12-19 01:25:15.077119+00
scryfall	\N	\N	\N	\N	\N	\N	\N	\N	\N	0	0	\N	\N	2026-12-19 01:25:15.077119+00
onepiece_official	\N	\N	\N	\N	\N	\N	\N	\N	\N	0	0	\N	\N	2026-12-19 01:25:15.077119+00
lorcanajson	\N	\N	\N	\N	\N	\N	\N	\N	\N	0	0	\N	\N	2026-12-19 01:25:15.077119+00
ygoprodeck	\N	\N	\N	\N	\N	\N	\N	\N	\N	0	0	\N	\N	2026-12-19 01:25:15.077119+00
weiss_official	\N	\N	\N	\N	\N	\N	\N	\N	\N	0	0	\N	\N	2026-12-19 01:25:15.077119+00
swudb	\N	\N	\N	\N	\N	\N	\N	\N	\N	0	0	\N	\N	2026-12-19 01:25:15.2791+00
fabcube	\N	\N	\N	\N	\N	\N	\N	\N	\N	0	0	\N	\N	2026-12-19 01:25:15.29091+00
digimoncardio	\N	\N	\N	\N	\N	\N	\N	\N	\N	0	0	\N	\N	2026-12-19 01:25:15.29091+00
gatcg	\N	\N	\N	\N	\N	\N	\N	\N	\N	0	0	\N	\N	2026-12-19 01:25:15.29091+00
altered	\N	\N	\N	\N	\N	\N	\N	\N	\N	0	0	\N	\N	2026-12-19 01:25:15.299286+00
sorcery	\N	\N	\N	\N	\N	\N	\N	\N	\N	0	0	\N	\N	2026-12-19 01:25:15.299286+00
wowtcg	\N	\N	\N	\N	\N	\N	\N	\N	\N	0	0	\N	\N	2026-12-19 01:25:15.30957+00
dbs_official	\N	\N	\N	\N	\N	\N	\N	\N	\N	0	0	\N	\N	2026-12-19 01:25:15.321485+00
dbs_fusion_world_official	\N	\N	\N	\N	\N	\N	\N	\N	\N	0	0	\N	\N	2026-12-19 01:25:15.321485+00
unionarena_official	\N	\N	\N	\N	\N	\N	\N	\N	\N	0	0	\N	\N	2026-12-19 01:25:15.321485+00
gundam_official	\N	\N	\N	\N	\N	\N	\N	\N	\N	0	0	\N	\N	2026-12-19 01:25:15.321485+00
battlespirits_official	\N	\N	\N	\N	\N	\N	\N	\N	\N	0	0	\N	\N	2026-12-19 01:25:15.321485+00
fftcg	\N	\N	\N	\N	\N	\N	\N	\N	\N	0	0	\N	\N	2026-12-19 01:25:15.332577+00
shadowverse_evolve	\N	\N	\N	\N	\N	\N	\N	\N	\N	0	0	\N	\N	2026-12-19 01:25:15.332577+00
godzilla	\N	\N	\N	\N	\N	\N	\N	\N	\N	0	0	\N	\N	2026-12-19 01:25:15.332577+00
universus	\N	\N	\N	\N	\N	\N	\N	\N	\N	0	0	\N	\N	2026-12-19 01:25:15.332577+00
cardfight_vanguard	\N	\N	\N	\N	\N	\N	\N	\N	\N	0	0	\N	\N	2026-12-19 01:25:15.332577+00
hololive	\N	\N	\N	\N	\N	\N	\N	\N	\N	0	0	\N	\N	2026-12-19 01:25:15.332577+00
duel_masters	\N	\N	\N	\N	\N	\N	\N	\N	\N	0	0	\N	\N	2026-12-19 01:25:15.332577+00
cookierun_braverse	\N	\N	\N	\N	\N	\N	\N	\N	\N	0	0	\N	\N	2026-12-19 01:25:15.332577+00
force_of_will	\N	\N	\N	\N	\N	\N	\N	\N	\N	0	0	\N	\N	2026-12-19 01:25:15.332577+00
wixoss	\N	\N	\N	\N	\N	\N	\N	\N	\N	0	0	\N	\N	2026-12-19 01:25:15.332577+00
alpha_clash	\N	\N	\N	\N	\N	\N	\N	\N	\N	0	0	\N	\N	2026-12-19 01:25:15.332577+00
riftbound	\N	\N	\N	\N	\N	\N	\N	\N	\N	0	0	\N	\N	2026-12-19 01:25:15.332577+00
\.


--
-- Data for Name: catalog_sources; Type: TABLE DATA; Schema: public; Owner: -
--

COPY public.catalog_sources (id, game, name, base_url, attribution_url, coverage_note, enabled, created_at, updated_at) FROM stdin;
tcgdex	pokemon	TCGdex	https://api.tcgdex.net/v2	https://www.tcgdex.net/	Community-maintained multilingual catalog; some historical cards have no image.	t	2026-12-19 01:25:15.077119+00	2026-12-19 01:25:15.236866+00
scryfall	magic	Scryfall	https://api.scryfall.com	https://scryfall.com/docs/api	Community-maintained catalog of Magic printings; images may be delayed for new cards.	t	2026-12-19 01:25:15.077119+00	2026-12-19 01:25:15.236866+00
onepiece_official	one_piece	One Piece Card Game official catalog	https://en.onepiece-cardgame.com/cardlist/	https://en.onepiece-cardgame.com/cardlist/	Official English series catalog; ingested politely with cached full snapshots.	t	2026-12-19 01:25:15.077119+00	2026-12-19 01:25:15.236866+00
lorcanajson	lorcana	LorcanaJSON	https://lorcanajson.org/files/current	https://lorcanajson.org/	Versioned community snapshot with decodable publisher-hosted JPEG references.	t	2026-12-19 01:25:15.077119+00	2026-12-19 01:25:15.236866+00
ygoprodeck	yugioh	YGOPRODeck	https://db.ygoprodeck.com/api/v7	https://ygoprodeck.com/api-guide/	Artwork-to-set-printing relationships are not provided by the source.	t	2026-12-19 01:25:15.077119+00	2026-12-19 01:25:15.236866+00
weiss_official	weiss_schwarz	Weiss Schwarz official catalog	https://ws-tcg.com/cardlist/	https://ws-tcg.com/cardlist/	Official catalog availability and historical English coverage require verification.	t	2026-12-19 01:25:15.077119+00	2026-12-19 01:25:15.236866+00
swudb	star_wars_unlimited	Star Wars: Unlimited DB	https://api.swu-db.com	https://swu-db.com	Community-maintained complete Star Wars: Unlimited catalog.	t	2026-12-19 01:25:15.2791+00	2026-12-19 01:25:15.2791+00
fabcube	flesh_and_blood	The FAB Cube	https://raw.githubusercontent.com/the-fab-cube/flesh-and-blood-cards/refs/heads/main	https://thefabcube.com	Community-maintained Flesh and Blood card database.	t	2026-12-19 01:25:15.29091+00	2026-12-19 01:25:15.29091+00
digimoncardio	digimon	DigimonCard.io	https://digimoncard.io/api-public	https://digimoncard.io	Community-maintained Digimon Card Game database.	t	2026-12-19 01:25:15.29091+00	2026-12-19 01:25:15.29091+00
gatcg	grand_archive	Grand Archive Index	https://api.gatcg.com	https://gatcg.com	Official Grand Archive TCG developer API.	t	2026-12-19 01:25:15.29091+00	2026-12-19 01:25:15.29091+00
altered	altered	Altered TCG Card Database	https://raw.githubusercontent.com/PolluxTroy0/Altered-TCG-Card-Database/main	https://altered.gg	Community-maintained complete Altered TCG catalog with multilingual support.	t	2026-12-19 01:25:15.299286+00	2026-12-19 01:25:15.299286+00
sorcery	sorcery	Sorcery: Contested Realm	https://api.sorcerytcg.com	https://sorcerytcg.com	Official Sorcery: Contested Realm public card API.	t	2026-12-19 01:25:15.299286+00	2026-12-19 01:25:15.299286+00
wowtcg	world_of_warcraft	WoW TCG Browser	https://wow.tcgbrowser.com	https://wow.tcgbrowser.com	Complete database of World of Warcraft Trading Card Game cards and MMO loot cards.	t	2026-12-19 01:25:15.30957+00	2026-12-19 01:25:15.30957+00
dbs_official	dragon_ball_super	Dragon Ball Super Card Game Official	https://www.dbs-cardgame.com/us-en/cardlist	https://www.dbs-cardgame.com/us-en/cardlist/	Official Bandai Dragon Ball Super Card Game (Masters) catalog.	t	2026-12-19 01:25:15.321485+00	2026-12-19 01:25:15.321485+00
dbs_fusion_world_official	dbs_fusion_world	Dragon Ball Super Fusion World Official	https://www.dbs-cardgame.com/fw/en/cardlist	https://www.dbs-cardgame.com/fw/en/cardlist/	Official Bandai Dragon Ball Super Fusion World card database.	t	2026-12-19 01:25:15.321485+00	2026-12-19 01:25:15.321485+00
unionarena_official	union_arena	Union Arena Official	https://www.unionarena-tcg.com/na/cardlist	https://www.unionarena-tcg.com/na/cardlist/	Official Bandai Union Arena English card database.	t	2026-12-19 01:25:15.321485+00	2026-12-19 01:25:15.321485+00
gundam_official	gundam	Gundam Card Game Official	https://www.gundam-gcg.com/en/cards	https://www.gundam-gcg.com/en/cards/	Official Bandai Gundam Card Game database.	t	2026-12-19 01:25:15.321485+00	2026-12-19 01:25:15.321485+00
battlespirits_official	battlespirits_saga	Battle Spirits Saga Official	https://battlespirits-saga.com/cards	https://battlespirits-saga.com/cards/	Official Bandai Battle Spirits Saga card database.	t	2026-12-19 01:25:15.321485+00	2026-12-19 01:25:15.321485+00
fftcg	fftcg	Final Fantasy TCG Official	https://fftcg.square-enix-games.com	https://fftcg.square-enix-games.com	Official Square Enix Final Fantasy Trading Card Game card database with multi-language support (EN, JA, DE, ES, FR, IT).	t	2026-12-19 01:25:15.332577+00	2026-12-19 01:25:15.332577+00
shadowverse_evolve	shadowverse_evolve	Shadowverse: Evolve Official	https://en.shadowverse-evolve.com	https://en.shadowverse-evolve.com/cards/	Official Bushiroad & Cygames Shadowverse: Evolve card database.	t	2026-12-19 01:25:15.332577+00	2026-12-19 01:25:15.332577+00
godzilla	godzilla	Godzilla Card Game Official	https://en.godzilla-cardgame.com	https://en.godzilla-cardgame.com/cardlist/	Official Bushiroad & Toho Godzilla Card Game database.	t	2026-12-19 01:25:15.332577+00	2026-12-19 01:25:15.332577+00
universus	universus	UVS Ultra	https://uvsultra.online	https://uvsultra.online	Community and competitive UniVersus card database and deckbuilder.	t	2026-12-19 01:25:15.332577+00	2026-12-19 01:25:15.332577+00
cardfight_vanguard	vanguard	Cardfight!! Vanguard Official	https://en.cf-vanguard.com	https://en.cf-vanguard.com/cardlist/	Official Bushiroad Cardfight!! Vanguard card database.	t	2026-12-19 01:25:15.332577+00	2026-12-19 01:25:15.332577+00
hololive	hololive	hololive Official Card Game	https://hololive-official-cardgame.com	https://hololive-official-cardgame.com/cardlist/	Official Cover Corp & Bushiroad hololive Official Card Game database.	t	2026-12-19 01:25:15.332577+00	2026-12-19 01:25:15.332577+00
duel_masters	duel_masters	Duel Masters Index	https://raw.githubusercontent.com/Latepate64/duel-masters-json/master	https://github.com/Latepate64/duel-masters-json	Complete classic English Duel Masters card database.	t	2026-12-19 01:25:15.332577+00	2026-12-19 01:25:15.332577+00
cookierun_braverse	cookie_run	CookieRun: Braverse (TCGCSV)	https://tcgcsv.com/tcgplayer	https://tcgcsv.com	CookieRun: Braverse card catalog mirrored from TCGplayer.	t	2026-12-19 01:25:15.332577+00	2026-12-19 01:25:15.332577+00
force_of_will	force_of_will	Force of Will (TCGCSV)	https://tcgcsv.com/tcgplayer	https://tcgcsv.com	Force of Will card catalog mirrored from TCGplayer.	t	2026-12-19 01:25:15.332577+00	2026-12-19 01:25:15.332577+00
wixoss	wixoss	WIXOSS (TCGCSV)	https://tcgcsv.com/tcgplayer	https://tcgcsv.com	WIXOSS card catalog mirrored from TCGplayer.	t	2026-12-19 01:25:15.332577+00	2026-12-19 01:25:15.332577+00
alpha_clash	alpha_clash	Alpha Clash (TCGCSV)	https://tcgcsv.com/tcgplayer	https://tcgcsv.com	Alpha Clash card catalog mirrored from TCGplayer.	t	2026-12-19 01:25:15.332577+00	2026-12-19 01:25:15.332577+00
riftbound	riftbound	Riftbound: League of Legends TCG (TCGCSV)	https://tcgcsv.com/tcgplayer	https://tcgcsv.com	Riftbound: League of Legends TCG card catalog mirrored from TCGplayer.	t	2026-12-19 01:25:15.332577+00	2026-12-19 01:25:15.332577+00
\.


--
-- Data for Name: catalog_sync_runs; Type: TABLE DATA; Schema: public; Owner: -
--

COPY public.catalog_sync_runs (id, source_id, mode, status, started_at, finished_at, upstream_version, fetched_count, inserted_count, updated_count, deactivated_count, image_count, error) FROM stdin;
\.


--
-- Data for Name: error_cards; Type: TABLE DATA; Schema: public; Owner: -
--

COPY public.error_cards (id, card_id, error_type, description, estimated_value_multiplier, submitted_by, image_url, created_at) FROM stdin;
\.


--
-- Data for Name: portfolio; Type: TABLE DATA; Schema: public; Owner: -
--

COPY public.portfolio (id, user_id, card_id, binder_id, condition, format, purchase_price, purchase_currency, added_at, variant, grade, grading_company, notes, is_public, custom_price, language, photo_path, photo_updated_at) FROM stdin;
00000000-0000-4000-8000-0000000000c1	00000000-0000-4000-8000-0000000000a1	swsh7-215	00000000-0000-4000-8000-0000000000b1	NM	Raw	500.00	EUR	2026-01-04 00:00:00+00	Alt Art	\N	\N	<b>escape me</b>	t	\N	en	\N	\N
00000000-0000-4000-8000-0000000000c2	00000000-0000-4000-8000-0000000000a1	op01-120	\N	LP	Graded	200.00	USD	2026-01-05 00:00:00+00	SEC	\N	\N	\N	f	\N	ja	\N	\N
\.


--
-- Data for Name: portfolio_history; Type: TABLE DATA; Schema: public; Owner: -
--

COPY public.portfolio_history (id, user_id, valuation, recorded_at) FROM stdin;
\.


--
-- Data for Name: price_alerts; Type: TABLE DATA; Schema: public; Owner: -
--

COPY public.price_alerts (id, user_id, card_id, target_price, currency, is_active, created_at) FROM stdin;
\.


--
-- Data for Name: price_history; Type: TABLE DATA; Schema: public; Owner: -
--

COPY public.price_history (id, card_id, price_usd, price_eur, recorded_at) FROM stdin;
\.


--
-- Data for Name: schema_migrations; Type: TABLE DATA; Schema: public; Owner: -
--

COPY public.schema_migrations (version, dirty) FROM stdin;
41	f
\.


--
-- Data for Name: user_badges; Type: TABLE DATA; Schema: public; Owner: -
--

COPY public.user_badges (user_id, badge_id, earned_at) FROM stdin;
\.


--
-- Data for Name: users; Type: TABLE DATA; Schema: public; Owner: -
--

COPY public.users (id, email, password_hash, created_at, is_verified, verification_token, xp, rank_title, avatar_url, last_email_sent_at, condition_multipliers, public_slug, is_public_profile, mfa_secret, mfa_enabled, is_admin, currency, session_version, verification_expires_at, last_heartbeat_at) FROM stdin;
00000000-0000-4000-8000-0000000000a1	harness@example.test	$2a$12$dOX6xKPDMk3xr9nm3KQs7uPyxM2ORUHde/skVsJx62Tb6dgl8.0iK	2026-01-02 03:04:05+00	t	\N	120	Novice Collector	\N	\N	{"HP": 0.5, "LP": 0.9, "MP": 0.7, "NM": 1.0, "DMG": 0.3}	harness-vault	t	\N	f	f	EUR	0	\N	\N
00000000-0000-4000-8000-0000000000a2	admin@example.test	$2a$12$dOX6xKPDMk3xr9nm3KQs7uPyxM2ORUHde/skVsJx62Tb6dgl8.0iK	2026-01-02 03:04:05+00	t	\N	0	Novice Collector	\N	\N	{"HP": 0.5, "LP": 0.9, "MP": 0.7, "NM": 1.0, "DMG": 0.3}	\N	f	\N	f	t	USD	0	\N	\N
\.


--
-- Data for Name: wantlist; Type: TABLE DATA; Schema: public; Owner: -
--

COPY public.wantlist (id, user_id, card_id, target_price, notes, created_at) FROM stdin;
00000000-0000-4000-8000-0000000000d1	00000000-0000-4000-8000-0000000000a1	swsh45-19	99.50	want "quotes" & amp	2026-01-06 00:00:00+00
\.


--
-- Name: audit_logs_id_seq; Type: SEQUENCE SET; Schema: public; Owner: -
--

SELECT pg_catalog.setval('public.audit_logs_id_seq', 1, false);


--
-- Name: card_images_id_seq; Type: SEQUENCE SET; Schema: public; Owner: -
--

SELECT pg_catalog.setval('public.card_images_id_seq', 1, false);


--
-- Name: price_alerts_id_seq; Type: SEQUENCE SET; Schema: public; Owner: -
--

SELECT pg_catalog.setval('public.price_alerts_id_seq', 1, false);


--
-- Name: price_history_id_seq; Type: SEQUENCE SET; Schema: public; Owner: -
--

SELECT pg_catalog.setval('public.price_history_id_seq', 1, false);


--
-- Name: audit_logs audit_logs_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.audit_logs
    ADD CONSTRAINT audit_logs_pkey PRIMARY KEY (id);


--
-- Name: badges badges_name_key; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.badges
    ADD CONSTRAINT badges_name_key UNIQUE (name);


--
-- Name: badges badges_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.badges
    ADD CONSTRAINT badges_pkey PRIMARY KEY (id);


--
-- Name: binders binders_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.binders
    ADD CONSTRAINT binders_pkey PRIMARY KEY (id);


--
-- Name: card_fingerprints card_fingerprints_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.card_fingerprints
    ADD CONSTRAINT card_fingerprints_pkey PRIMARY KEY (image_id, algorithm, algorithm_version, transform);


--
-- Name: card_images card_images_card_id_source_image_id_key; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.card_images
    ADD CONSTRAINT card_images_card_id_source_image_id_key UNIQUE (card_id, source_image_id);


--
-- Name: card_images card_images_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.card_images
    ADD CONSTRAINT card_images_pkey PRIMARY KEY (id);


--
-- Name: cards cards_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.cards
    ADD CONSTRAINT cards_pkey PRIMARY KEY (id);


--
-- Name: catalog_printing_images catalog_printing_images_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.catalog_printing_images
    ADD CONSTRAINT catalog_printing_images_pkey PRIMARY KEY (printing_id, image_id);


--
-- Name: catalog_printings catalog_printings_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.catalog_printings
    ADD CONSTRAINT catalog_printings_pkey PRIMARY KEY (id);


--
-- Name: catalog_printings catalog_printings_source_id_source_printing_id_language_var_key; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.catalog_printings
    ADD CONSTRAINT catalog_printings_source_id_source_printing_id_language_var_key UNIQUE (source_id, source_printing_id, language, variant);


--
-- Name: catalog_source_state catalog_source_state_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.catalog_source_state
    ADD CONSTRAINT catalog_source_state_pkey PRIMARY KEY (source_id);


--
-- Name: catalog_sources catalog_sources_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.catalog_sources
    ADD CONSTRAINT catalog_sources_pkey PRIMARY KEY (id);


--
-- Name: catalog_sync_runs catalog_sync_runs_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.catalog_sync_runs
    ADD CONSTRAINT catalog_sync_runs_pkey PRIMARY KEY (id);


--
-- Name: error_cards error_cards_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.error_cards
    ADD CONSTRAINT error_cards_pkey PRIMARY KEY (id);


--
-- Name: portfolio_history portfolio_history_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.portfolio_history
    ADD CONSTRAINT portfolio_history_pkey PRIMARY KEY (id);


--
-- Name: portfolio portfolio_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.portfolio
    ADD CONSTRAINT portfolio_pkey PRIMARY KEY (id);


--
-- Name: price_alerts price_alerts_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.price_alerts
    ADD CONSTRAINT price_alerts_pkey PRIMARY KEY (id);


--
-- Name: price_history price_history_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.price_history
    ADD CONSTRAINT price_history_pkey PRIMARY KEY (id);


--
-- Name: schema_migrations schema_migrations_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.schema_migrations
    ADD CONSTRAINT schema_migrations_pkey PRIMARY KEY (version);


--
-- Name: user_badges user_badges_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.user_badges
    ADD CONSTRAINT user_badges_pkey PRIMARY KEY (user_id, badge_id);


--
-- Name: users users_email_key; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.users
    ADD CONSTRAINT users_email_key UNIQUE (email);


--
-- Name: users users_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.users
    ADD CONSTRAINT users_pkey PRIMARY KEY (id);


--
-- Name: users users_public_slug_key; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.users
    ADD CONSTRAINT users_public_slug_key UNIQUE (public_slug);


--
-- Name: wantlist wantlist_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.wantlist
    ADD CONSTRAINT wantlist_pkey PRIMARY KEY (id);


--
-- Name: idx_binders_user_id_is_default; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX idx_binders_user_id_is_default ON public.binders USING btree (user_id) WHERE (is_default = true);


--
-- Name: idx_card_fingerprints_algorithm; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_card_fingerprints_algorithm ON public.card_fingerprints USING btree (algorithm, algorithm_version, transform);


--
-- Name: idx_card_images_content_sha256; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_card_images_content_sha256 ON public.card_images USING btree (content_sha256) WHERE (content_sha256 IS NOT NULL);


--
-- Name: idx_card_images_work_queue; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_card_images_work_queue ON public.card_images USING btree (status, next_attempt_at) WHERE (status = ANY (ARRAY['pending'::text, 'failed'::text, 'processing'::text]));


--
-- Name: idx_cards_catalog_last_seen_run; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_cards_catalog_last_seen_run ON public.cards USING btree (last_seen_run_id) WHERE (last_seen_run_id IS NOT NULL);


--
-- Name: idx_cards_catalog_lookup; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_cards_catalog_lookup ON public.cards USING btree (game, language, catalog_active);


--
-- Name: idx_cards_catalog_source_identity; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX idx_cards_catalog_source_identity ON public.cards USING btree (source_id, source_card_id, language) WHERE ((source_id IS NOT NULL) AND (source_card_id IS NOT NULL));


--
-- Name: idx_cards_game; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_cards_game ON public.cards USING btree (game);


--
-- Name: idx_cards_name; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_cards_name ON public.cards USING btree (name);


--
-- Name: idx_cards_name_trgm; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_cards_name_trgm ON public.cards USING gist (name public.gist_trgm_ops);


--
-- Name: idx_cards_phash; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_cards_phash ON public.cards USING btree (phash);


--
-- Name: idx_cards_price_checked_at; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_cards_price_checked_at ON public.cards USING btree (price_checked_at) WHERE (superseded_by_card_id IS NULL);


--
-- Name: idx_cards_superseded_by; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_cards_superseded_by ON public.cards USING btree (superseded_by_card_id) WHERE (superseded_by_card_id IS NOT NULL);


--
-- Name: idx_catalog_printings_card; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_catalog_printings_card ON public.catalog_printings USING btree (card_id, catalog_active);


--
-- Name: idx_catalog_printings_last_seen_run; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_catalog_printings_last_seen_run ON public.catalog_printings USING btree (last_seen_run_id) WHERE (last_seen_run_id IS NOT NULL);


--
-- Name: idx_catalog_sync_runs_source_started; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_catalog_sync_runs_source_started ON public.catalog_sync_runs USING btree (source_id, started_at DESC);


--
-- Name: idx_error_cards_lookup; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_error_cards_lookup ON public.error_cards USING btree (card_id);


--
-- Name: idx_portfolio_binder; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_portfolio_binder ON public.portfolio USING btree (binder_id);


--
-- Name: idx_portfolio_history_user_date; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_portfolio_history_user_date ON public.portfolio_history USING btree (user_id, recorded_at);


--
-- Name: idx_portfolio_history_user_hour; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX idx_portfolio_history_user_hour ON public.portfolio_history USING btree (user_id, date_trunc('hour'::text, (recorded_at AT TIME ZONE 'UTC'::text)));


--
-- Name: idx_portfolio_public; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_portfolio_public ON public.portfolio USING btree (user_id, is_public);


--
-- Name: idx_portfolio_user; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_portfolio_user ON public.portfolio USING btree (user_id);


--
-- Name: idx_portfolio_user_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_portfolio_user_id ON public.portfolio USING btree (user_id);


--
-- Name: idx_price_alerts_card_active; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_price_alerts_card_active ON public.price_alerts USING btree (card_id, is_active);


--
-- Name: idx_price_alerts_user_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_price_alerts_user_id ON public.price_alerts USING btree (user_id);


--
-- Name: idx_price_history_card_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_price_history_card_id ON public.price_history USING btree (card_id);


--
-- Name: idx_users_public_slug; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_users_public_slug ON public.users USING btree (public_slug) WHERE (is_public_profile = true);


--
-- Name: idx_wantlist_user; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_wantlist_user ON public.wantlist USING btree (user_id);


--
-- Name: binders binders_user_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.binders
    ADD CONSTRAINT binders_user_id_fkey FOREIGN KEY (user_id) REFERENCES public.users(id) ON DELETE CASCADE;


--
-- Name: card_fingerprints card_fingerprints_image_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.card_fingerprints
    ADD CONSTRAINT card_fingerprints_image_id_fkey FOREIGN KEY (image_id) REFERENCES public.card_images(id) ON DELETE CASCADE;


--
-- Name: card_images card_images_card_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.card_images
    ADD CONSTRAINT card_images_card_id_fkey FOREIGN KEY (card_id) REFERENCES public.cards(id) ON DELETE CASCADE;


--
-- Name: cards cards_last_seen_run_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.cards
    ADD CONSTRAINT cards_last_seen_run_id_fkey FOREIGN KEY (last_seen_run_id) REFERENCES public.catalog_sync_runs(id);


--
-- Name: cards cards_source_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.cards
    ADD CONSTRAINT cards_source_id_fkey FOREIGN KEY (source_id) REFERENCES public.catalog_sources(id);


--
-- Name: cards cards_superseded_by_card_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.cards
    ADD CONSTRAINT cards_superseded_by_card_id_fkey FOREIGN KEY (superseded_by_card_id) REFERENCES public.cards(id) ON DELETE RESTRICT;


--
-- Name: catalog_printing_images catalog_printing_images_image_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.catalog_printing_images
    ADD CONSTRAINT catalog_printing_images_image_id_fkey FOREIGN KEY (image_id) REFERENCES public.card_images(id) ON DELETE CASCADE;


--
-- Name: catalog_printing_images catalog_printing_images_printing_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.catalog_printing_images
    ADD CONSTRAINT catalog_printing_images_printing_id_fkey FOREIGN KEY (printing_id) REFERENCES public.catalog_printings(id) ON DELETE CASCADE;


--
-- Name: catalog_printings catalog_printings_card_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.catalog_printings
    ADD CONSTRAINT catalog_printings_card_id_fkey FOREIGN KEY (card_id) REFERENCES public.cards(id) ON DELETE CASCADE;


--
-- Name: catalog_printings catalog_printings_last_seen_run_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.catalog_printings
    ADD CONSTRAINT catalog_printings_last_seen_run_id_fkey FOREIGN KEY (last_seen_run_id) REFERENCES public.catalog_sync_runs(id);


--
-- Name: catalog_printings catalog_printings_source_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.catalog_printings
    ADD CONSTRAINT catalog_printings_source_id_fkey FOREIGN KEY (source_id) REFERENCES public.catalog_sources(id) ON DELETE CASCADE;


--
-- Name: catalog_source_state catalog_source_state_source_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.catalog_source_state
    ADD CONSTRAINT catalog_source_state_source_id_fkey FOREIGN KEY (source_id) REFERENCES public.catalog_sources(id) ON DELETE CASCADE;


--
-- Name: catalog_sync_runs catalog_sync_runs_source_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.catalog_sync_runs
    ADD CONSTRAINT catalog_sync_runs_source_id_fkey FOREIGN KEY (source_id) REFERENCES public.catalog_sources(id) ON DELETE CASCADE;


--
-- Name: error_cards error_cards_card_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.error_cards
    ADD CONSTRAINT error_cards_card_id_fkey FOREIGN KEY (card_id) REFERENCES public.cards(id) ON DELETE CASCADE;


--
-- Name: error_cards error_cards_submitted_by_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.error_cards
    ADD CONSTRAINT error_cards_submitted_by_fkey FOREIGN KEY (submitted_by) REFERENCES public.users(id);


--
-- Name: portfolio portfolio_binder_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.portfolio
    ADD CONSTRAINT portfolio_binder_id_fkey FOREIGN KEY (binder_id) REFERENCES public.binders(id) ON DELETE SET NULL;


--
-- Name: portfolio portfolio_card_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.portfolio
    ADD CONSTRAINT portfolio_card_id_fkey FOREIGN KEY (card_id) REFERENCES public.cards(id) ON DELETE CASCADE;


--
-- Name: portfolio_history portfolio_history_user_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.portfolio_history
    ADD CONSTRAINT portfolio_history_user_id_fkey FOREIGN KEY (user_id) REFERENCES public.users(id) ON DELETE CASCADE;


--
-- Name: portfolio portfolio_user_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.portfolio
    ADD CONSTRAINT portfolio_user_id_fkey FOREIGN KEY (user_id) REFERENCES public.users(id) ON DELETE CASCADE;


--
-- Name: user_badges user_badges_badge_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.user_badges
    ADD CONSTRAINT user_badges_badge_id_fkey FOREIGN KEY (badge_id) REFERENCES public.badges(id) ON DELETE CASCADE;


--
-- Name: user_badges user_badges_user_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.user_badges
    ADD CONSTRAINT user_badges_user_id_fkey FOREIGN KEY (user_id) REFERENCES public.users(id) ON DELETE CASCADE;


--
-- Name: wantlist wantlist_user_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.wantlist
    ADD CONSTRAINT wantlist_user_id_fkey FOREIGN KEY (user_id) REFERENCES public.users(id) ON DELETE CASCADE;


--
-- PostgreSQL database dump complete
--

\unrestrict mac74BlhWZaa3U5saRNvGpl3ascrURk0MNvTueAZRWUbyIwmiWcDnQfydvYWsuL
