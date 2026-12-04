#!/usr/bin/env bash
set -euo pipefail

fixtures=${1:?expected the resource preview fixture directory}
output=$(mktemp -d)
trap 'rm -rf "$output"' EXIT

soffice --version
for name in matrix-word.docx matrix-sheet.xlsx matrix-slides.pptx; do
    soffice "-env:UserInstallation=file://$output/profile" \
        --headless --convert-to pdf --outdir "$output" "$fixtures/$name"
    pdf="$output/${name%.*}.pdf"
    test -s "$pdf"
    test "$(head -c 5 "$pdf")" = '%PDF-'
done
rg --version
/opt/talos/browser/venv/bin/python -c 'import browser_use'
