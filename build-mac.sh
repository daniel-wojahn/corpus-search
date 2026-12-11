#!/bin/sh
set -eu

cd "$(dirname "$0")"
"${MAVEN:-mvn}" -B "$@" package
app_name='Tibetan Document Search'
if [ -e "dist/$app_name.app" ]; then
    printf '%s\n' "Move the existing dist/$app_name.app before packaging." >&2
    exit 1
fi

stage=$(mktemp -d "$PWD/target/package.XXXXXX")
trap 'rm -rf "$stage"' EXIT
cp target/tibetan-document-search-0.1.0.jar "$stage/"
cp -R target/lib "$stage/"
"${JAVA_HOME:+$JAVA_HOME/bin/}jpackage" \
    --type app-image --input "$stage" --dest dist \
    --name "$app_name" --app-version 0.1.0 \
    --mac-package-identifier local.documents.tibetan-search \
    --main-jar tibetan-document-search-0.1.0.jar --main-class search.SearchApp
