#!/bin/sh
# Fixture ticket source: a ticket that shows the settings it was given.
json=$(printf '%s' "${TDE_SETTINGS-}" | sed 's/"/\\"/g')
printf '{"id": "%s", "title": "%s|%s|%s", "description": "%s"}\n' "$1" \
  "${TDE_SETTING_TEAM-}" "${TDE_SETTING_PROJECT-}" "${TDE_SETTING_ON-}" "$json"
