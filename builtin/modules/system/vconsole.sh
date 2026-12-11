check_font() {
  font=/usr/share/kbd/consolefonts/$1
  for path in "$font" "$font".gz "$font".psfu "$font".psfu.gz "$font".psf "$font".psf.gz; do
    if test -f "$path" && test -r "$path"; then
      case "$path" in
        *.gz)
          /usr/bin/gzip -t -- "$path" || return 1
          /usr/bin/gzip -dc -- "$path" | /usr/bin/psfxtable -i - -o /dev/null
          ;;
        *) /usr/bin/psfxtable -i "$path" -o /dev/null ;;
      esac
      return "$?"
    fi
  done
  printf 'Virtual console font is unavailable: %s\n' "$1" >&2
  return 1
}

keys=
while IFS= read -r line || test -n "$line"; do
  case "$line" in
    ''|'#'*) continue ;;
    KEYMAP=*|FONT=*) ;;
    *)
      printf 'Invalid virtual console setting: %s\n' "$line" >&2
      exit 1 ;;
  esac
  key=${line%%=*}
  name=${line#*=}
  case "$name" in
    ''|[!A-Za-z0-9_]*|*[!A-Za-z0-9_.+-]*)
      printf 'Invalid virtual console %s name: %s\n' "$key" "$name" >&2
      exit 1 ;;
  esac
  case " $keys " in
    *" $key "*)
      printf 'Duplicate virtual console setting: %s\n' "$key" >&2
      exit 1 ;;
  esac
  keys="$keys $key"

  if test "$key" = KEYMAP; then
    /usr/bin/loadkeys --parse -- "$name"
  elif ! check_font "$name"; then
    printf 'Invalid PSF console font: %s\n' "$name" >&2
    exit 1
  fi
done < "$1"
