check_available() {
  /usr/bin/awk -v "needed=$1" -v "available=$2" '
    function normalize(name) {
      name = tolower(name)
      sub(/\.utf-8/, ".utf8", name)
      return name
    }
    BEGIN {
      count = split(available, names, "\n")
      for (i = 1; i <= count; i++)
        present[normalize(names[i])] = 1
      count = split(needed, names, "\n")
      for (i = 1; i <= count; i++)
        if (names[i] != "" && !(normalize(names[i]) in present)) {
          print "Locale is unavailable: " names[i] > "/dev/stderr"
          status = 1
        }
      exit status
    }
  '
}

read_locale_list() {
  names=$(/usr/bin/awk '
    /^#/ || /^$/ { next }
    /^[a-z][a-z0-9]*(_[A-Z0-9]+)?\.UTF-8(@[A-Za-z][A-Za-z0-9_-]*)? UTF-8$/ && !seen[$1]++ {
      print $1
      next
    }
    { print "Invalid locale.gen entry at line " NR > "/dev/stderr"; exit 1 }
  ' "$1") || return 1
  if test -z "$names"; then
    printf 'locale.gen requires at least one UTF-8 locale\n' >&2
    return 1
  fi
  printf '%s\n' "$names"
}

check_sources() {
  while IFS= read -r name; do
    base=${name%%.*}
    case "$name" in
      *@*) base="$base@${name#*@}" ;;
    esac
    if ! test -r "/usr/local/share/i18n/locales/$name" &&
       ! test -r "/usr/share/i18n/locales/$name" &&
       ! test -r "/usr/local/share/i18n/locales/$base" &&
       ! test -r "/usr/share/i18n/locales/$base"; then
      printf 'Locale source is unavailable: %s\n' "$name" >&2
      return 1
    fi
  done <<END_OF_LOCALES
$1
END_OF_LOCALES
}

operation=$1
shift
case "$operation" in
  check-config)
    needed=$(/usr/bin/awk -F= '
      /^#/ || /^$/ { next }
      /^(LANG|LC_TIME|LC_MESSAGES)=(C|POSIX|C\.UTF-8|[a-z][a-z0-9]*(_[A-Z0-9]+)?\.UTF-8(@[A-Za-z][A-Za-z0-9_-]*)?)$/ && !seen[$1]++ {
        print $2
        next
      }
      { print "Invalid locale.conf entry at line " NR > "/dev/stderr"; exit 1 }
    ' "$1")
    shift
    if test "$#" -eq 0; then
      available=$(LC_ALL=C /usr/bin/locale -a)
    else
      check_sources "$(printf '%s\n' "$@")"
      available=$(printf '%s\n' C POSIX C.UTF-8 "$@")
    fi
    check_available "$needed" "$available"
    ;;
  check-list)
    needed=$(read_locale_list "$1")
    check_sources "$needed"
    ;;
  generate)
    needed=$(read_locale_list /etc/locale.gen)
    check_sources "$needed"
    expected=$(printf '%s\n' "$needed" | /usr/bin/wc -l)
    staged=$(/usr/bin/mktemp -d /usr/lib/locale/.dotm-locale.XXXXXXXX)
    trap '/usr/bin/rm -rf -- "$staged"' EXIT
    trap 'exit 1' HUP INT TERM
    # Arch's locale-gen can ignore localedef failures, even with an output file.
    # Record the status of each compiler invocation inside the private directory.
    /usr/bin/mkdir "$staged/.tools"
    /usr/bin/cat > "$staged/.tools/localedef" <<'END_OF_LOCALEDEF'
#!/usr/bin/sh
status=0
/usr/bin/localedef "$@" || status=$?
printf '%s\n' "$status" >> /usr/lib/locale/.dotm-localedef-results || exit 1
exit "$status"
END_OF_LOCALEDEF
    /usr/bin/chmod 0700 "$staged/.tools/localedef"
    # shellcheck disable=SC2016
    available=$(/usr/bin/unshare --mount --propagation private /usr/bin/sh -eu -c '
      /usr/bin/mount --bind "$1" /usr/lib/locale
      PATH=/usr/lib/locale/.tools:$PATH LC_ALL=C /usr/bin/locale-gen >&2
      LC_ALL=C /usr/bin/locale -a
    ' dotm-locale-gen "$staged")
    if ! /usr/bin/awk -v "expected=$expected" '
      $0 != 0 { failed = 1 }
      END { exit (NR != expected || failed) }
    ' "$staged/.dotm-localedef-results"; then
      printf 'locale-gen reported a failed or missing localedef invocation\n' >&2
      exit 1
    fi
    check_available "$needed" "$available"
    test -s "$staged/locale-archive"
    /usr/bin/mv -T -- "$staged/locale-archive" /usr/lib/locale/locale-archive
    ;;
  *)
    printf 'Unknown locale operation: %s\n' "$operation" >&2
    exit 1
    ;;
esac
