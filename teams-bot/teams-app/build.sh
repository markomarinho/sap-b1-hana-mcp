#!/bin/sh
# Builds the Microsoft Teams app package (.zip) to upload in Teams:
#   ./build.sh <MICROSOFT_APP_ID> <BOT_DOMAIN>
# Example:
#   ./build.sh 11111111-2222-3333-4444-555555555555 sapbot.example.com
set -eu
cd "$(dirname "$0")"

APP_ID="${1:?usage: ./build.sh <MICROSOFT_APP_ID> <BOT_DOMAIN>}"
DOMAIN="${2:?usage: ./build.sh <MICROSOFT_APP_ID> <BOT_DOMAIN>}"

echo "$APP_ID" | grep -Eq '^[0-9a-fA-F-]{36}$' || {
  echo "Error: APP_ID must be a valid GUID (got: $APP_ID)" >&2
  exit 1
}

out="$(mktemp -d)"
trap 'rm -rf "$out"' EXIT

sed -e "s/{{MICROSOFT_APP_ID}}/$APP_ID/g" \
    -e "s/your-bot-domain.example.com/$DOMAIN/g" \
    manifest.json > "$out/manifest.json"
cp color.png outline.png "$out/"

rm -f sap-b1-assistant-teams.zip
(cd "$out" && zip -q -X "$OLDPWD/sap-b1-assistant-teams.zip" manifest.json color.png outline.png)
echo "Created: $(pwd)/sap-b1-assistant-teams.zip"
