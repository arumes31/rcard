#!/bin/sh
# Reset the harness database to the seed snapshot (run before every server start).
psql -q -v ON_ERROR_STOP=1 -c "SET client_min_messages=warning; DROP SCHEMA public CASCADE; CREATE SCHEMA public;" >/dev/null
psql -q -v ON_ERROR_STOP=1 -f /harness/seed.sql >/dev/null
