#!/bin/bash
# A tool for the tests of `run.rs`. It does what the files in $PLACE say.
cd "$PLACE"; echo x >> starts
case $1 in
  inbox) . ./inbox ;;
  mcp)
    while read -r line; do
      case $line in
        *'"initialize"'*) echo x >> hellos; [ -e mute ] && exit 1
          echo '{"jsonrpc":"2.0","method":"notifications/message"}'
          echo '{"jsonrpc":"2.0","id":"hello","result":{}}' ;;
        *tools/list*) cat list ;;
        *tools/call*) echo "$line" > asked; . ./call ;;
      esac
    done ;;
  *) for last; do :; done; eval "$last" ;;
esac
