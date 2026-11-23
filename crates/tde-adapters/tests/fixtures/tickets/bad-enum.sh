#!/bin/sh
# Fixture ticket source: an enum field whose value is not one of its options.
printf '{"id": "%s", "fields": [{"name": "c", "type": "enum", "position": 0, "label": "C", "value": "red", "options": ["green"]}]}\n' "$1"
