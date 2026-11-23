#!/bin/sh
# Fixture ticket source: prints one ticket with every core section, custom fields
# of every type (an enum included), for the id in $1. Invented data.
id=$1
cat <<JSON
{
  "id": "$id",
  "title": "Paint the bikeshed",
  "status": "in-progress",
  "type": "story",
  "priority": "high",
  "assignee": "sam",
  "description": "Pick a colour and paint it.",
  "acceptance": ["primer on", {"text": "two coats", "done": true}],
  "relationships": {
    "parent": {"id": "DEMO-1", "title": "Garden refresh"},
    "children": [{"id": "DEMO-8"}],
    "blocks": [{"id": "DEMO-9", "status": "open"}],
    "blocked_by": [{"id": "DEMO-3", "title": "Buy paint", "status": "done"}],
    "depends_on": [{"id": "DEMO-4"}],
    "related": [{"id": "OTHER-2"}]
  },
  "links": [{"url": "https://example.com/mr/5", "label": "MR !5", "kind": "mr"}],
  "comments": [{"author": "lee", "time": "2026-01-02T09:30:00Z", "body": "Green?"}],
  "activity": [{"time": "2026-01-01", "actor": "sam", "text": "moved to in-progress"}],
  "fields": [
    {"name": "points", "type": "int", "position": 2, "label": "Points", "value": 3},
    {"name": "colour", "type": "enum", "position": 1, "label": "Colour", "value": "green", "options": ["green", "blue"]},
    {"name": "due", "type": "date", "position": 3, "label": "Due", "value": "2026-02-01"},
    {"name": "tags", "type": "list", "position": 4, "label": "Tags", "value": ["garden"]},
    {"name": "notes", "type": "markdown", "position": 5, "label": "Notes", "value": "*soon*"},
    {"name": "spec", "type": "url", "position": 6, "label": "Spec", "value": "https://example.com/spec"},
    {"name": "owner", "type": "string", "position": 0, "label": "Owner", "value": "sam"}
  ]
}
JSON
