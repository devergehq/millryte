#!/bin/bash
# The Floor of a Mac in tests/across.rs. As a page server it is the stand-in. Otherwise it does what the last word of the command says, as a
# line of shell, in $PLACE, and each start of a command leaves a line in `starts`.
[ "$1" = serve ] && exec "$SERVES" "$@"
# For an agent it plays the Floor of tests/far.rs.
[ "$1" = mcp ] && exec /bin/bash "$PLAYS" "$@"
cd "$PLACE" || exit 9
echo x >> starts
echo "$MILLRYTE_CALLER" > caller
for last; do :; done
eval "$last"
