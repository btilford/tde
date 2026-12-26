#!/bin/sh
# Fixture list command: one work item titled by the team setting.
printf '[{"id": "ABC-1", "title": "%s"}]\n' "${TDE_SETTING_TEAM-}"
