#!/bin/sh
# Thin overlay launcher for /usr/bin/sikemux and /usr/bin/sikemux-host.
# Runs whichever of /usr/local/lib/sikemux/current and /usr/lib/sikemux is newer.
set -eu

name=${0##*/}
case "$name" in
  sikemux | sikemux-host) ;;
  *) name=sikemux ;;
esac

SYS_DIR="${SIKEMUX_SYSTEM_DIR:-/usr/lib/sikemux}"
OVR_DIR="${SIKEMUX_OVERLAY_DIR:-/usr/local/lib/sikemux/current}"

if [ -n "${APPDIR:-}" ] && [ "${GIO_MODULE_DIR:-}" = "$APPDIR/usr/lib/gio/modules" ]; then
  _appdir_prefix="$APPDIR/usr/share:/usr/share:"
  case "${XDG_DATA_DIRS:-}" in
    "$_appdir_prefix"*)
      _xdg="${XDG_DATA_DIRS#"$_appdir_prefix"}"
      if [ -n "$_xdg" ]; then
        export XDG_DATA_DIRS="$_xdg"
      else
        unset XDG_DATA_DIRS
      fi
      ;;
  esac
  unset _appdir_prefix _xdg APPDIR GDK_BACKEND GDK_PIXBUF_MODULE_FILE GIO_MODULE_DIR \
    GI_TYPELIB_PATH GSETTINGS_SCHEMA_DIR GST_PLUGIN_PATH_1_0 GST_PLUGIN_SCANNER_1_0 \
    GST_PLUGIN_SYSTEM_PATH_1_0 GST_PTP_HELPER_1_0 GST_REGISTRY_REUSE_PLUGIN_SCANNER \
    GTK_DATA_PREFIX GTK_EXE_PREFIX GTK_IM_MODULE_FILE GTK_PATH GTK_THEME
fi

# Returns 0 if semver $1 > semver $2, 1 otherwise.
semver_gt() {
  a=$1
  b=$2
  [ "$a" != "$b" ] || return 1
  a_core=${a%%-*}
  b_core=${b%%-*}
  a_pre=""
  b_pre=""
  case "$a" in *-*) a_pre=${a#*-} ;; esac
  case "$b" in *-*) b_pre=${b#*-} ;; esac

  old_ifs=${IFS:-}
  IFS=.
  # shellcheck disable=SC2086
  set -- $a_core
  a1=${1:-0} a2=${2:-0} a3=${3:-0}
  # shellcheck disable=SC2086
  set -- $b_core
  b1=${1:-0} b2=${2:-0} b3=${3:-0}
  IFS=$old_ifs

  if [ "$a1" -ne "$b1" ]; then [ "$a1" -gt "$b1" ]; return $?; fi
  if [ "$a2" -ne "$b2" ]; then [ "$a2" -gt "$b2" ]; return $?; fi
  if [ "$a3" -ne "$b3" ]; then [ "$a3" -gt "$b3" ]; return $?; fi

  [ -z "$a_pre" ] && [ -n "$b_pre" ] && return 0
  [ -n "$a_pre" ] && [ -z "$b_pre" ] && return 1

  while [ -n "$a_pre" ] || [ -n "$b_pre" ]; do
    case "$a_pre" in
      *.*) ai=${a_pre%%.*} a_pre=${a_pre#*.} ;;
      *) ai=$a_pre a_pre="" ;;
    esac
    case "$b_pre" in
      *.*) bi=${b_pre%%.*} b_pre=${b_pre#*.} ;;
      *) bi=$b_pre b_pre="" ;;
    esac
    [ "$ai" = "$bi" ] && continue
    [ -z "$ai" ] && return 1
    [ -z "$bi" ] && return 0
    case "$ai:$bi" in
      *[!0-9]*:*[!0-9]*)
        [ "$(printf '%s\n%s\n' "$ai" "$bi" | LC_ALL=C sort | head -n 1)" = "$bi" ]
        return $?
        ;;
      *[!0-9]*:*) return 0 ;;
      *:*[!0-9]*) return 1 ;;
      *) [ "$ai" -gt "$bi" ]; return $? ;;
    esac
  done
  return 1
}

ovr_bin=""
if [ -f "$OVR_DIR/VERSION" ]; then
  if [ -x "$OVR_DIR/$name" ]; then
    ovr_bin="$OVR_DIR/$name"
  elif [ "$name" = sikemux ] && [ -x "$OVR_DIR/app/AppRun" ]; then
    ovr_bin="$OVR_DIR/app/AppRun"
  fi
fi

sys_bin=""
if [ -x "$SYS_DIR/$name" ]; then
  sys_bin="$SYS_DIR/$name"
fi

if [ -n "$ovr_bin" ] && [ -n "$sys_bin" ]; then
  read -r ovr_ver <"$OVR_DIR/VERSION" || ovr_ver=""
  if [ -f "$SYS_DIR/VERSION" ]; then
    read -r sys_ver <"$SYS_DIR/VERSION" || sys_ver=""
  else
    sys_ver=""
  fi
  if [ -n "$ovr_ver" ] && { [ -z "$sys_ver" ] || semver_gt "$ovr_ver" "$sys_ver"; }; then
    exec "$ovr_bin" "$@"
  fi
  exec "$sys_bin" "$@"
elif [ -n "$ovr_bin" ]; then
  exec "$ovr_bin" "$@"
elif [ -n "$sys_bin" ]; then
  exec "$sys_bin" "$@"
else
  printf 'sikemux: could not find %s in %s or %s\n' "$name" "$OVR_DIR" "$SYS_DIR" >&2
  exit 127
fi
