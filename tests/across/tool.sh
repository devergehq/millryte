#!/bin/bash
# The Floor of a Mac in tests/across.rs. As a page server it is the stand-in. Otherwise it does what the last word of the command says, as a
# line of shell, in $PLACE, and each start of a command leaves a line in `starts`.
[ "$1" = serve ] && exec "$SERVES" "$@"
# For an agent it plays the Floor of tests/far.rs.
[ "$1" = mcp ] && exec /bin/bash "$PLAYS" "$@"
# As Review Desk it says which files came with the call.
if [ "$1" = evidence ]; then
  echo x >> "$PLACE/starts"
  exec /usr/bin/shasum -a 256 "$PWD"/*/*
fi
cd "$PLACE" || exit 9
echo x >> starts
echo "$MILLRYTE_CALLER" > caller
for last; do :; done
# It can begin with the name of an option.
eval -- "$last"
