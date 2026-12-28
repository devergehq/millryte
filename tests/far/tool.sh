#!/bin/bash
# Plays the Floor on the Mac with the records, for tests/far.rs. It does what the files in $PLACE say, and the text of `say` is what it
# does, as a line of shell. Each start of a command leaves a line in `starts`, and each
# call of an agent tool one in `calls`. As Review Desk or Drafting Desk it runs the file `does`, which finds the folder of the call in $HERE and the
# words in "$@".
HERE="$PWD"
cd "$PLACE" || exit 9
[ "$1" = mcp ] || echo x >> starts
echo "$*" > words
echo "$MILLRYTE_CALLER" > caller
case $1 in
  inbox) . ./inbox ;;
  brief | evidence | linear | sheet | export | project) . ./does ;;
  mcp)
    while read -r line; do
      id=${line#*\"id\":}; id=${id%%,*}; id=${id%\}}
      case $line in
        *'"initialize"'*) echo '{"jsonrpc":"2.0","id":'"$id"',"result":{"protocolVersion":"2025-11-25","capabilities":{"tools":{}},"serverInfo":{"name":"floor","version":"there"},"instructions":"from there"}}' ;;
        *tools/list*) echo '{"jsonrpc":"2.0","id":'"$id"',"result":{"tools":[{"name":"floor_say","inputSchema":{"type":"object"}},{"name":"floor_inbox","inputSchema":{"type":"object"}},{"name":"floor_secret","inputSchema":{"type":"object"}},{"name":"drafting_add","inputSchema":{"type":"object"}},{"name":"drafting_export","inputSchema":{"type":"object"}}]}}' ;;
        *tools/call*) echo x >> calls; MORE=; . ./call; echo '{"jsonrpc":"2.0","id":'"$id"',"result":{"content":[{"type":"text","text":"'"$TEXT"'"}]'"$MORE"'}}' ;;
      esac
    done ;;
  *) for last; do :; done; eval "$last" ;;
esac
