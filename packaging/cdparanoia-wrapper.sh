#!/bin/sh
# Only cdparanoia sees our bundled libcdda; nothing else in the app inherits this path.
lib=$(dirname "$(readlink -f "$0")")/../lib/discmaster
LD_LIBRARY_PATH=$lib exec "$lib/cdparanoia" "$@"
