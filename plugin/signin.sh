#!/bin/bash
# What the iCloud card's "Sign in" runs, in a terminal: the apps' own sign-in command, which opens Apple's sign-in
# page in a private browser window and waits for it. The password is typed there, into Apple's page; nothing here
# asks for it, reads it or keeps it.
set -u

if ! command -v icloud >/dev/null 2>&1; then
  echo "icloud is not installed. The bar widget only shows what the iCloud apps do:"
  echo "  https://github.com/ferdousbhai/icloud-for-omarchy#install"
  exit 1
fi

echo "Opening Apple's sign-in window. Sign in with your Apple ID and password (Keep me signed in); this goes on once the window closes."
echo
if icloud auth sign-in; then
  exit 0
fi
echo
echo "Not signed in. Try again from the widget, or run: icloud auth sign-in"
exit 1
