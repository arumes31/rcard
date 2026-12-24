#!/bin/sh
# End-to-end write-flow smoke against a running rcard at $BASE. Prints one line per step.
set -u
B=${BASE:-http://app:18066}
J=/tmp/jar; rm -f $J
ok=0; bad=0
csrf() { curl -s -b $J -c $J "$B$1" | grep -oE 'name="gorilla.csrf.Token" value="[^"]+"|"X-CSRF-Token": *"[^"]+"|csrf-token" content="[^"]+"' | head -1 | sed -E 's/.*"([^"]+)"$/\1/; s/&#43;/+/g'; }
step() { # name expected-status method path [curl args...]
  n=$1; e=$2; m=$3; p=$4; shift 4
  s=$(curl -s -o /tmp/body -w '%{http_code}' -b $J -c $J -X "$m" -H "X-CSRF-Token: $T" -H "Referer: $B/" "$@" "$B$p")
  if [ "$s" = "$e" ]; then ok=$((ok+1)); echo "ok   $n $s"; else bad=$((bad+1)); echo "FAIL $n got $s want $e: $(head -c 200 /tmp/body)"; fi
}
T=$(csrf /auth)
step login 303 POST /auth/login --data-urlencode "email=$EMAIL" --data-urlencode "password=$PASSWORD" -d remember=on
T=$(csrf "/?view=home")
[ -n "$T" ] || echo "FAIL no csrf token on dashboard"
step dashboard 200 GET /dashboard -H "HX-Request: true"
step add-card 200 POST /portfolio/add -d card_id=swsh7-215 -d game=pokemon -d language=en
ITEM=$(psql -tAc "SELECT id FROM portfolio WHERE user_id='$USER_ID' ORDER BY added_at DESC LIMIT 1")
[ -n "$ITEM" ] && echo "ok   item-created" || { echo "FAIL item not in db"; bad=$((bad+1)); }
step edit-card 200 POST /portfolio/edit -d item_id=$ITEM -d custom_price=0 -d grade=PSA10 -d notes=smoke
psql -tAc "SELECT custom_price, notes FROM portfolio WHERE id='$ITEM'"
step detail 200 GET /portfolio/$ITEM -H "HX-Request: true"
grep -q Custom /tmp/body && echo "ok   custom-price-0-shows-custom" || { echo "FAIL custom price 0 not shown as Custom"; bad=$((bad+1)); }
step binder-create 200 POST /binders/create -d name=SmokeBinder
BID=$(psql -tAc "SELECT id FROM binders WHERE user_id='$USER_ID' AND name='SmokeBinder' LIMIT 1")
step binder-assign 204 POST /portfolio/binder -d item_id=$ITEM -d binder_id=$BID
step binder-view 200 GET /binders/$BID -H "HX-Request: true"
step visibility 200 POST /portfolio/toggle-visibility -d item_id=$ITEM
step wantlist-add 200 POST /wantlist/add -d card_id=swsh45-19 -d target_price=3.5
step wantlist 200 GET /wantlist -H "HX-Request: true"
step settings 200 POST /settings -d currency=EUR
step price 200 GET "/api/cards/price?id=swsh7-215"
step export 200 GET /portfolio/export
step heartbeat 200 POST /api/gamification/heartbeat
step scan-no-image 400 POST /api/scan -F game=pokemon
step delete-card 200 POST /portfolio/delete -d item_id=$ITEM
[ -z "$(psql -tAc "SELECT 1 FROM portfolio WHERE id='$ITEM'")" ] && echo "ok   item-deleted" || { echo "FAIL item still in db"; bad=$((bad+1)); }
step logout 303 POST /auth/logout
step after-logout 303 GET /dashboard
echo "passed=$ok failed=$bad"
