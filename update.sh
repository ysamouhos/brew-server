#!/usr/bin/env bash
# brew-server updater.
#
# Updates a brew-server that runs from a git checkout of this repository,
# with Docker Compose or as a systemd service:
#
#   1. backs up the config file, every file you changed in the checkout
#      (e.g. sample/brew-server.toml, docker-compose.yml) and the server's
#      state files (call history, users, stunned radios, SMS queue, ...),
#   2. pulls the new version (fast-forward only, your changed files are put
#      back exactly as they were),
#   3. builds it, restarts the server and checks that it comes up healthy,
#   4. rolls back to the old version, config and state if it does not.
#
# Run it from anywhere: sudo ./update.sh   (./update.sh --help for options)
# Backups go to /var/backups/brew-server/<date-time>/, the last 5 are kept.

set -euo pipefail

# --- re-run from a copy: `git pull` replaces this file while bash reads it ---
if [[ -z "${BREW_UPDATE_COPY:-}" ]]; then
    self="$(readlink -f "${BASH_SOURCE[0]}")"
    copy="$(mktemp /tmp/brew-update.XXXXXX)"
    cp "$self" "$copy"
    chmod 700 "$copy"
    export BREW_UPDATE_COPY="$copy" BREW_UPDATE_ORIG="$self"
    exec bash "$copy" "$@"
fi
# A child started by --button-run shares the copy and the lock of its parent.
[[ -n "${BREW_UPDATE_CHILD:-}" ]] || trap 'rm -f "$BREW_UPDATE_COPY"' EXIT

# --- options ---------------------------------------------------------------
MODE=auto            # auto | docker | systemd | manual
REPO=""              # git checkout of brew-server
SERVICE=""           # systemd unit
CONTAINER=""         # docker container
CONFIG=""            # config file (override)
BRANCH=""            # branch to update to (default: the current one)
REMOTE=""            # remote to update from (default: the branch's remote)
BACKUP_ROOT="${BREW_BACKUP_DIR:-/var/backups/brew-server}"
KEEP=5
ASSUME_YES=0
CHECK_ONLY=0
FORCE=0
NO_ROLLBACK=0
DO_ROLLBACK=0
ROLLBACK_FROM=""
HEALTH_TIMEOUT=120
SOURCE=""            # name of an allowed update source (see --add-source)
ACTION=update        # update | restart | install-button | uninstall-button | button-run | add-source | remove-source | list-sources
BUTTON_ACTION=""     # --button-run: check | update | restart | timer ("" = read the request file)
SRC_ARGS=()
ETC_DIR="${BREW_UPDATE_ETC:-/etc/brew-update}"
UNIT_DIR="${BREW_UPDATE_UNIT_DIR:-/etc/systemd/system}"

usage() {
    cat <<'EOF'
Usage: sudo ./update.sh [options]

Updates brew-server to the newest version of its branch. Finds the install by
itself (Docker Compose container or systemd service started from a git
checkout of brew-server). Backs up config and state first and rolls back if
the new version does not start.

Options:
  -y, --yes             do not ask before updating
  -c, --check           only show whether an update is available
  -b, --branch NAME     update to this branch (default: the current branch)
      --remote NAME     git remote to update from (default: the branch's remote)
  -f, --force           rebuild and restart even if already up to date
      --rollback [DIR]  go back to the state saved in a backup
                        (default: the newest one in the backup directory)
      --no-rollback     keep the new version even if the health check fails
      --list-backups    list the backups and exit
      --restart         only restart the server and check that it comes up

Update button on the dashboard (needs systemd on this host):
      --install-button  set up the helper that runs updates and restarts asked
                        for on the dashboard (Server settings, Software update)
      --uninstall-button  remove it again
      --add-source NAME URL [BRANCH]
                        allow another update source (git repository and
                        branch, default main) to be chosen on the dashboard
      --remove-source NAME
      --list-sources
      --source NAME     update from this allowed source now

Only needed when the install is not found by itself:
      --mode MODE       docker | systemd | manual (manual: build only)
      --dir PATH        the brew-server git checkout
      --service NAME    the systemd unit (default: brew-server)
      --container NAME  the Docker container
      --config PATH     the config file
      --backup-dir PATH where backups go (default: /var/backups/brew-server)
      --keep N          backups to keep (default: 5)
      --timeout SEC     health check time (default: 120)
  -h, --help            this help
EOF
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        -y|--yes) ASSUME_YES=1 ;;
        -c|--check) CHECK_ONLY=1 ;;
        -b|--branch) BRANCH="${2:?--branch needs a name}"; shift ;;
        --remote) REMOTE="${2:?--remote needs a name}"; shift ;;
        -f|--force) FORCE=1 ;;
        --rollback)
            DO_ROLLBACK=1
            if [[ $# -gt 1 && "${2:0:1}" != "-" ]]; then ROLLBACK_FROM="$2"; shift; fi ;;
        --no-rollback) NO_ROLLBACK=1 ;;
        --list-backups) MODE=list ;;
        --restart) ACTION=restart ;;
        --install-button) ACTION=install-button ;;
        --uninstall-button) ACTION=uninstall-button ;;
        --button-run)
            ACTION=button-run
            if [[ $# -gt 1 && "${2:0:1}" != "-" ]]; then BUTTON_ACTION="$2"; shift; fi ;;
        --add-source)
            ACTION=add-source
            SRC_ARGS=("${2:?--add-source needs NAME URL [BRANCH]}" "${3:?--add-source needs NAME URL [BRANCH]}")
            shift 2
            if [[ $# -gt 1 && "${2:0:1}" != "-" ]]; then SRC_ARGS+=("$2"); shift; else SRC_ARGS+=(main); fi ;;
        --remove-source) ACTION=remove-source; SRC_ARGS=("${2:?--remove-source needs a name}"); shift ;;
        --list-sources) ACTION=list-sources ;;
        --source) SOURCE="${2:?--source needs a name}"; shift ;;
        --mode) MODE="${2:?--mode needs a value}"; shift ;;
        --dir) REPO="${2:?--dir needs a path}"; shift ;;
        --service) SERVICE="${2:?--service needs a name}"; shift ;;
        --container) CONTAINER="${2:?--container needs a name}"; shift ;;
        --config) CONFIG="${2:?--config needs a path}"; shift ;;
        --backup-dir) BACKUP_ROOT="${2:?--backup-dir needs a path}"; shift ;;
        --keep) KEEP="${2:?--keep needs a number}"; shift ;;
        --timeout) HEALTH_TIMEOUT="${2:?--timeout needs seconds}"; shift ;;
        -h|--help) usage; exit 0 ;;
        *) echo "Unknown option: $1 (see --help)" >&2; exit 2 ;;
    esac
    shift
done

# --- output ----------------------------------------------------------------
if [[ -t 1 ]]; then
    B=$'\e[1m'; R=$'\e[31m'; G=$'\e[32m'; Y=$'\e[33m'; N=$'\e[0m'
else
    B=""; R=""; G=""; Y=""; N=""
fi
step() { echo "${B}==>${N} $*"; }
info() { echo "    $*"; }
warn() { echo "${Y}WARNING:${N} $*" >&2; }
die()  {
    echo "${R}ERROR:${N} $*" >&2
    # A run that told the stations "update running" and stops before the restart.
    [[ "${NOTICE_PHASE:-}" != building ]] || notice "$NOTICE_KIND" failed || true
    exit 1
}

# --- root ------------------------------------------------------------------
if [[ $EUID -ne 0 ]]; then
    command -v sudo >/dev/null || die "run this as root"
    # Run the original file again under sudo; it makes its own copy.
    exec sudo BREW_BACKUP_DIR="$BACKUP_ROOT" bash "$BREW_UPDATE_ORIG" "$@"
fi

# Started by systemd (update button, timer) there is no HOME and no terminal:
# git then finds no stored login for a private repository and must not ask.
if [[ -z "${HOME:-}" || ! -d "$HOME" ]]; then
    HOME="$(getent passwd 0 | cut -d: -f6)"; export HOME="${HOME:-/root}"
fi
[[ -t 0 ]] || export GIT_TERMINAL_PROMPT=0

if [[ -z "${BREW_UPDATE_CHILD:-}" ]]; then
    { exec 9>/run/brew-update.lock; } 2>/dev/null || exec 9>/tmp/brew-update.lock
    flock -n 9 || die "another update is running"
fi

# --- helpers ---------------------------------------------------------------
# A repository URL without its credentials (https://user:token@host/...), for
# anything that is shown or logged.
mask_url() { sed -E 's#(://)[^/@]*@#\1#' <<<"$1"; }
OWNER=root
# Runs a command as the owner of the checkout, so git and cargo leave no
# root-owned files behind and find the owner's Rust toolchain.
as_owner() {
    if [[ "$OWNER" == root ]]; then
        "$@"
    else
        sudo -u "$OWNER" -H "$@"
    fi
}
g() { as_owner git -C "$REPO" "$@"; }

is_brew_checkout() {
    [[ -d "$1" ]] && [[ -f "$1/Cargo.toml" ]] \
        && grep -q '^name = "brew-server"' "$1/Cargo.toml" 2>/dev/null \
        && git -C "$1" -c safe.directory='*' rev-parse --git-dir >/dev/null 2>&1
}
repo_root() { git -C "$1" -c safe.directory='*' rev-parse --show-toplevel 2>/dev/null; }

version_at() { # version_at <commit>
    g show "$1:Cargo.toml" 2>/dev/null | sed -n 's/^version = "\(.*\)"/\1/p' | head -n1
}

COMPOSE=()
find_compose() {
    if docker compose version >/dev/null 2>&1; then
        COMPOSE=(docker compose)
    elif command -v docker-compose >/dev/null 2>&1; then
        COMPOSE=(docker-compose)
    else
        return 1
    fi
}
need_compose() { find_compose || die "Docker Compose not found (neither 'docker compose' nor 'docker-compose')"; }
# Container id of the compose service (running or not).
service_container() {
    docker ps -aq --filter "label=com.docker.compose.project=$COMPOSE_PROJECT" \
        --filter "label=com.docker.compose.service=$COMPOSE_SERVICE" | head -n1
}
compose() { # runs compose for the detected project
    local args=(-p "$COMPOSE_PROJECT") f
    local IFS=','
    for f in $COMPOSE_FILES; do args+=(-f "$f"); done
    unset IFS
    # 9>&-: what Compose starts must not inherit (and keep) the update lock.
    (cd "$COMPOSE_DIR" && "${COMPOSE[@]}" "${args[@]}" "$@" 9>&-)
}

# Value of `key = "..."` inside [section] of a TOML file ("" = top level).
toml_get() { # toml_get <file> <section> <key>
    awk -v sec="$2" -v key="$3" '
        /^[[:space:]]*\[/ { s=$0; gsub(/^[[:space:]]*\[+|\]+.*$/, "", s); cur=s; next }
        cur==sec {
            line=$0; sub(/#.*/, "", line)
            if (match(line, "^[[:space:]]*" key "[[:space:]]*=[[:space:]]*\"[^\"]*\"")) {
                v=substr(line, RSTART, RLENGTH); sub(/^[^"]*"/, "", v); sub(/"$/, "", v); print v; exit
            }
        }' "$1" 2>/dev/null
}

# --- detection -------------------------------------------------------------
COMPOSE_DIR=""; COMPOSE_PROJECT=""; COMPOSE_FILES=""; COMPOSE_SERVICE=""
DATA_DIR=""        # systemd: working directory of the service
BIN_PATHS=()       # systemd: installed binaries outside the checkout
DATA_MOUNT=/var/lib/brew-server  # docker: where the image keeps its state

detect_docker() {
    command -v docker >/dev/null 2>&1 || return 1
    docker info >/dev/null 2>&1 || return 1
    local c candidates=()
    if [[ -n "$CONTAINER" ]]; then
        candidates=("$CONTAINER")
    else
        # Every container (running or not) started by Compose from a
        # brew-server checkout; the running one wins.
        while read -r c; do candidates+=("$c"); done < <(docker ps -a --format '{{.Names}}' 2>/dev/null)
    fi
    local best="" wd
    for c in "${candidates[@]}"; do
        wd="$(docker inspect -f '{{index .Config.Labels "com.docker.compose.project.working_dir"}}' "$c" 2>/dev/null || true)"
        [[ -n "$wd" ]] && is_brew_checkout "$wd" || continue
        if [[ -z "$best" ]] || [[ "$(docker inspect -f '{{.State.Running}}' "$c")" == true ]]; then
            best="$c"
        fi
    done
    if [[ -z "$best" && -n "$CONTAINER" ]]; then
        docker inspect "$CONTAINER" >/dev/null 2>&1 || die "container '$CONTAINER' not found"
        die "container '$CONTAINER' was not started with Docker Compose from a brew-server git checkout; this script cannot rebuild it (see README, How to update)"
    fi
    [[ -n "$best" ]] || return 1
    CONTAINER="$best"
    COMPOSE_DIR="$(docker inspect -f '{{index .Config.Labels "com.docker.compose.project.working_dir"}}' "$CONTAINER")"
    COMPOSE_PROJECT="$(docker inspect -f '{{index .Config.Labels "com.docker.compose.project"}}' "$CONTAINER")"
    COMPOSE_FILES="$(docker inspect -f '{{index .Config.Labels "com.docker.compose.project.config_files"}}' "$CONTAINER")"
    COMPOSE_SERVICE="$(docker inspect -f '{{index .Config.Labels "com.docker.compose.service"}}' "$CONTAINER")"
    [[ -n "$REPO" ]] || REPO="$(repo_root "$COMPOSE_DIR")"
    if [[ -z "$CONFIG" ]]; then
        CONFIG="$(docker inspect -f '{{range .Mounts}}{{if eq .Destination "/etc/brew-server.toml"}}{{.Source}}{{end}}{{end}}' "$CONTAINER")"
    fi
    return 0
}

# ExecStart of a unit as words: binary first, then arguments.
unit_argv() {
    systemctl show -p ExecStart --value "$1" 2>/dev/null \
        | sed -n 's/.*argv\[\]=\([^;]*\);.*/\1/p' | head -n1
}

detect_systemd() {
    command -v systemctl >/dev/null 2>&1 || return 1
    local unit="${SERVICE:-brew-server}"
    [[ "$unit" == *.service ]] || unit="$unit.service"
    [[ "$(systemctl show -p LoadState --value "$unit" 2>/dev/null)" == loaded ]] || return 1
    SERVICE="$unit"
    local argv=() exe wd
    read -r -a argv <<<"$(unit_argv "$SERVICE")"
    [[ ${#argv[@]} -gt 0 ]] || die "cannot read ExecStart of $SERVICE"
    exe="${argv[0]}"
    wd="$(systemctl show -p WorkingDirectory --value "$SERVICE" 2>/dev/null)"
    wd="${wd#!}"; wd="${wd#-}"
    [[ -n "$wd" ]] || wd=/
    DATA_DIR="$wd"
    # The config is the first argument that is not an option (cargo run: after --).
    local a cfg="" after_dd=0
    if [[ "$(basename "$exe")" == cargo ]]; then
        for a in "${argv[@]:1}"; do
            if [[ $after_dd -eq 1 && "$a" != -* ]]; then cfg="$a"; break; fi
            [[ "$a" == -- ]] && after_dd=1
        done
    else
        for a in "${argv[@]:1}"; do [[ "$a" != -* ]] && { cfg="$a"; break; }; done
    fi
    [[ -n "$cfg" ]] || cfg="brew-server.toml"
    [[ "$cfg" == /* ]] || cfg="$wd/$cfg"
    [[ -n "$CONFIG" ]] || CONFIG="$cfg"
    # Where is the checkout? Given, or the binary/working dir lives in one.
    if [[ -z "$REPO" ]]; then
        local d
        # ... or it is the folder this script was started from.
        for d in "$(dirname "$exe")" "$wd" "$(dirname "$cfg")" "$(dirname "$BREW_UPDATE_ORIG")"; do
            d="$(repo_root "$d" || true)"
            if [[ -n "$d" ]] && is_brew_checkout "$d"; then REPO="$d"; break; fi
        done
    fi
    [[ -n "$REPO" ]] || die "$SERVICE runs $exe, but no brew-server git checkout was found for it; give it with --dir PATH"
    # A binary installed outside the checkout (e.g. /usr/local/bin) is
    # replaced after the build; one inside target/ is replaced by cargo.
    if [[ "$(basename "$exe")" != cargo && "$exe" != "$REPO"/* ]]; then
        BIN_PATHS=("$exe")
        local other; other="$(dirname "$exe")/brew-history"
        [[ -e "$other" ]] && BIN_PATHS+=("$other")
    fi
    return 0
}

detect() {
    case "$MODE" in
        docker)
            need_compose
            detect_docker || die "no brew-server container started by Docker Compose found (give it with --container NAME)" ;;
        systemd)
            detect_systemd || die "systemd unit ${SERVICE:-brew-server} not found (give it with --service NAME)" ;;
        manual)
            [[ -n "$REPO" ]] || REPO="$(repo_root "$(dirname "$BREW_UPDATE_ORIG")" || true)" ;;
        auto)
            if [[ -n "$CONTAINER" ]]; then
                need_compose; detect_docker; MODE=docker
            elif [[ -n "$SERVICE" ]]; then
                detect_systemd || die "systemd unit $SERVICE not found"; MODE=systemd
            elif command -v docker >/dev/null 2>&1 && docker info >/dev/null 2>&1 \
                    && { find_compose; detect_docker; }; then
                MODE=docker
            elif detect_systemd; then
                MODE=systemd
            else
                die "no brew-server install found: neither a Docker Compose container from a brew-server checkout nor a systemd unit 'brew-server'.
       Give it with --container NAME, --service NAME, or --mode manual --dir PATH (build only)."
            fi ;;
        *) die "unknown --mode $MODE" ;;
    esac
    [[ -n "$REPO" ]] && is_brew_checkout "$REPO" || die "'${REPO:-?}' is not a git checkout of brew-server (give it with --dir PATH)"
    REPO="$(readlink -f "$REPO")"
    OWNER="$(stat -c %U "$REPO")"
}

# --- backups ---------------------------------------------------------------
list_backups() {
    ls -1d "$BACKUP_ROOT"/20* 2>/dev/null | sort
}

# State files of a systemd install: every untracked top-level file in the
# working directory, plus the files the config names (path / users_file /
# state_path), if they exist.
systemd_state_files() {
    local f p rel
    if [[ -n "$DATA_DIR" && "$DATA_DIR" != / && -d "$DATA_DIR" ]]; then
        for f in "$DATA_DIR"/* "$DATA_DIR"/.[!.]*; do
            [[ -f "$f" ]] || continue
            if [[ "$f" == "$REPO"/* ]]; then
                rel="${f#"$REPO"/}"
                g ls-files --error-unmatch -- "$rel" >/dev/null 2>&1 && continue
            fi
            echo "$f"
        done
    fi
    [[ -f "$CONFIG" ]] || return 0
    while read -r p; do
        [[ -n "$p" ]] || continue
        [[ "$p" == /* ]] || p="$DATA_DIR/$p"
        for f in "$p" "$p".*; do [[ -f "$f" ]] && echo "$f"; done
    done < <(grep -E '^[[:space:]]*(path|users_file|state_path)[[:space:]]*=' "$CONFIG" \
                | sed -n 's/^[^"]*"\([^"]*\)".*/\1/p')
}

BACKUP=""
CHANGED_FILES=()   # tracked files with local changes (kept across the update)
DELETED_FILES=()   # tracked files the user deleted

make_backup() {
    BACKUP="$BACKUP_ROOT/$(date +%Y%m%d-%H%M%S)"
    mkdir -p "$BACKUP/files"
    chmod 700 "$BACKUP_ROOT" "$BACKUP"
    step "Backing up to $BACKUP"

    # Files changed in the checkout (your config copy, docker-compose.yml ...).
    local line st path
    while IFS= read -r -d '' line; do
        st="${line:0:2}"; path="${line:3}"
        if [[ "$st" == R* || "$st" == C* ]]; then
            IFS= read -r -d '' _ || true   # rename source; keep the new name only
        fi
        if [[ -e "$REPO/$path" ]]; then
            CHANGED_FILES+=("$path")
            mkdir -p "$BACKUP/files/$(dirname "$path")"
            cp -p "$REPO/$path" "$BACKUP/files/$path"
        else
            DELETED_FILES+=("$path")
        fi
    done < <(g status --porcelain -z --untracked-files=no)
    if [[ ${#CHANGED_FILES[@]} -gt 0 ]]; then
        info "changed in the checkout (kept): ${CHANGED_FILES[*]}"
    fi

    # The config file itself, wherever it is.
    if [[ -n "$CONFIG" && -f "$CONFIG" ]]; then
        cp -p "$CONFIG" "$BACKUP/config.toml"
        info "config: $CONFIG"
    elif [[ -n "$CONFIG" ]]; then
        warn "config file $CONFIG not found, not backed up"
    fi

    # State files.
    if [[ "$MODE" == docker ]]; then
        local img; img="$(docker inspect -f '{{.Image}}' "$CONTAINER")"
        if docker run --rm --volumes-from "$CONTAINER" --user 0 --entrypoint tar "$img" \
                -C "$DATA_MOUNT" --exclude=./brew-update -cf - . >"$BACKUP/data.tar" 2>"$BACKUP/data.err"; then
            info "state: $DATA_MOUNT in container $CONTAINER ($(du -h "$BACKUP/data.tar" | cut -f1))"
            rm -f "$BACKUP/data.err"
        else
            warn "could not back up $DATA_MOUNT of $CONTAINER: $(cat "$BACKUP/data.err")"
            rm -f "$BACKUP/data.tar"
        fi
        IMAGE_ID="$img"
        IMAGE_NAME="$(docker inspect -f '{{.Config.Image}}' "$CONTAINER")"
        ROLLBACK_TAG="brew-server-rollback:$(basename "$BACKUP")"
        docker tag "$IMAGE_ID" "$ROLLBACK_TAG"
        info "image: $IMAGE_NAME kept as $ROLLBACK_TAG"
    elif [[ "$MODE" == systemd ]]; then
        local files=()
        while read -r path; do files+=("$path"); done < <(systemd_state_files | sort -u)
        if [[ ${#files[@]} -gt 0 ]]; then
            tar -cPf "$BACKUP/data.tar" "${files[@]}"
            info "state: ${#files[@]} files ($(du -h "$BACKUP/data.tar" | cut -f1))"
        fi
        # The running binaries, so a rollback needs no rebuild.
        mkdir -p "$BACKUP/bin"
        local b
        for b in "${BIN_PATHS[@]}" "$REPO/target/release/brew-server" "$REPO/target/release/brew-history"; do
            [[ -f "$b" ]] || continue
            cp -p "$b" "$BACKUP/bin/$(echo "$b" | sed 's#/#%#g')"
        done
    fi

    {
        printf 'B_MODE=%q\n' "$MODE"
        printf 'B_REPO=%q\n' "$REPO"
        printf 'B_COMMIT=%q\n' "$OLD_COMMIT"
        printf 'B_BRANCH=%q\n' "$OLD_BRANCH"
        printf 'B_VERSION=%q\n' "$OLD_VERSION"
        printf 'B_CONFIG=%q\n' "$CONFIG"
        printf 'B_SERVICE=%q\n' "$SERVICE"
        printf 'B_CONTAINER=%q\n' "$CONTAINER"
        printf 'B_COMPOSE_DIR=%q\n' "$COMPOSE_DIR"
        printf 'B_COMPOSE_PROJECT=%q\n' "$COMPOSE_PROJECT"
        printf 'B_COMPOSE_FILES=%q\n' "$COMPOSE_FILES"
        printf 'B_COMPOSE_SERVICE=%q\n' "$COMPOSE_SERVICE"
        printf 'B_IMAGE_NAME=%q\n' "${IMAGE_NAME:-}"
        printf 'B_ROLLBACK_TAG=%q\n' "${ROLLBACK_TAG:-}"
        printf 'B_DELETED=%q\n' "${DELETED_FILES[*]:-}"
    } >"$BACKUP/backup.env"
}

prune_backups() {
    local all=() n i
    while read -r i; do all+=("$i"); done < <(list_backups)
    n=$(( ${#all[@]} - KEEP ))
    for (( i = 0; i < n; i++ )); do
        local tag=""
        tag="$(sed -n 's/^B_ROLLBACK_TAG=//p' "${all[$i]}/backup.env" 2>/dev/null || true)"
        if [[ -n "$tag" && "$tag" != "''" ]] && command -v docker >/dev/null 2>&1; then
            docker rmi "$tag" >/dev/null 2>&1 || true
        fi
        rm -rf "${all[$i]}"
    done
}

# Puts the checkout's changed files back exactly as they were (content and
# modification time, so the running server's config watcher sees no change).
restore_changed_files() { # restore_changed_files <backup>
    local f
    [[ -d "$1/files" ]] || return 0
    while IFS= read -r -d '' f; do
        f="${f#"$1/files/"}"
        mkdir -p "$REPO/$(dirname "$f")"
        cp -p "$1/files/$f" "$REPO/$f"
        [[ "$OWNER" == root ]] || chown "$OWNER": "$REPO/$f"
    done < <(find "$1/files" -type f -print0)
}

# --- update steps ----------------------------------------------------------
# Moves the checkout to $1 and puts the changed files back.
checkout_to() { # checkout_to <commit> <branch> <backup>
    if [[ ${#CHANGED_FILES[@]} -gt 0 || ${#DELETED_FILES[@]} -gt 0 ]]; then
        g reset -q || return 1
        g checkout -q -- . || return 1
    fi
    if [[ -n "$2" && "$(g symbolic-ref -q --short HEAD || true)" != "$2" ]]; then
        if g show-ref -q --verify "refs/heads/$2"; then
            g checkout -q "$2" || return 1
        else
            g checkout -q -b "$2" "$1" || return 1
        fi
    fi
    g reset -q --keep "$1" || return 1
    restore_changed_files "$3" || return 1
    local f
    for f in ${DELETED_FILES[@]+"${DELETED_FILES[@]}"}; do rm -f "$REPO/$f"; done
    return 0
}

build_and_restart() {
    case "$MODE" in
        docker)
            step "Building the new image (this takes a few minutes)"
            compose build "$COMPOSE_SERVICE" || return 10
            step "Restarting $COMPOSE_SERVICE"
            notice update restarting
            compose up -d "$COMPOSE_SERVICE" || return 20 ;;
        systemd|manual)
            step "Building (this takes a few minutes)"
            if ! as_owner bash -lc "cd $(printf %q "$REPO") && cargo build --release --bins"; then
                if as_owner bash -lc 'command -v rustup' >/dev/null 2>&1; then
                    warn "build failed; updating the Rust toolchain and trying once more"
                    as_owner bash -lc 'rustup update --no-self-update stable' || true
                    as_owner bash -lc "cd $(printf %q "$REPO") && cargo build --release --bins" || return 10
                else
                    return 10
                fi
            fi
            [[ "$MODE" == manual ]] && return 0
            local b
            for b in ${BIN_PATHS[@]+"${BIN_PATHS[@]}"}; do
                install -m 755 "$REPO/target/release/$(basename "$b")" "$b.new" && mv -f "$b.new" "$b" || return 20
                info "installed $b"
            done
            step "Restarting $SERVICE"
            notice update restarting
            RESTARTS_BEFORE="$(systemctl show -p NRestarts --value "$SERVICE" 2>/dev/null || echo 0)"
            systemctl restart "$SERVICE" 9>&- || return 20 ;;
    esac
    return 0
}

# http(s)://127.0.0.1:<port>/healthz answers?
healthz() { # healthz <listen>
    local port="${1##*:}" host="${1%:*}"
    [[ -n "$port" ]] || return 1
    case "$host" in ""|0.0.0.0|"[::]"|"::") host=127.0.0.1 ;; esac
    curl -fsSk -m 3 "https://$host:$port/healthz" >/dev/null 2>&1 \
        || curl -fsS -m 3 "http://$host:$port/healthz" >/dev/null 2>&1
}

health_check() {
    step "Checking that the server comes up (up to ${HEALTH_TIMEOUT}s)"
    local t=0 ok_since=-1
    case "$MODE" in
        docker)
            local c restarts0 st health
            sleep 3
            c="$(service_container)"
            [[ -n "$c" ]] || { warn "container not found after the restart"; return 1; }
            restarts0="$(docker inspect -f '{{.RestartCount}}' "$c")"
            while (( t < HEALTH_TIMEOUT )); do
                st="$(docker inspect -f '{{.State.Status}}' "$c" 2>/dev/null || echo gone)"
                health="$(docker inspect -f '{{if .State.Health}}{{.State.Health.Status}}{{end}}' "$c" 2>/dev/null || true)"
                if [[ "$st" != running ]] || [[ "$(docker inspect -f '{{.RestartCount}}' "$c" 2>/dev/null)" != "$restarts0" ]]; then
                    warn "container is $st (restarts: $(docker inspect -f '{{.RestartCount}}' "$c" 2>/dev/null))"
                    docker logs --tail 30 "$c" 2>&1 | sed 's/^/    | /' >&2 || true
                    return 1
                fi
                [[ "$health" == healthy ]] && { info "container is healthy"; return 0; }
                if [[ -z "$health" ]]; then   # image without HEALTHCHECK: running 20 s
                    (( ok_since < 0 )) && ok_since=$t
                    (( t - ok_since >= 20 )) && { info "container is running"; return 0; }
                fi
                sleep 2; t=$((t + 2))
            done
            warn "container not healthy after ${HEALTH_TIMEOUT}s (health: ${health:-none})"
            docker logs --tail 30 "$c" 2>&1 | sed 's/^/    | /' >&2 || true
            return 1 ;;
        systemd)
            local brew_listen="" dash_listen="" have_curl=0
            if [[ -f "$CONFIG" ]]; then
                brew_listen="$(toml_get "$CONFIG" "" listen)"
                dash_listen="$(toml_get "$CONFIG" dashboard listen)"
            fi
            command -v curl >/dev/null 2>&1 && have_curl=1
            sleep 3
            while (( t < HEALTH_TIMEOUT )); do
                local active restarts
                active="$(systemctl is-active "$SERVICE" 2>/dev/null || true)"
                restarts="$(systemctl show -p NRestarts --value "$SERVICE" 2>/dev/null || echo 0)"
                if [[ "$active" == failed || "$restarts" != "${RESTARTS_BEFORE:-0}" ]]; then
                    warn "$SERVICE is $active (restarts: $restarts)"
                    journalctl -u "$SERVICE" -n 30 --no-pager 2>/dev/null | sed 's/^/    | /' >&2 || true
                    return 1
                fi
                if [[ "$active" == active ]]; then
                    if (( have_curl )) && { healthz "${brew_listen:-0.0.0.0:9000}" || { [[ -n "$dash_listen" ]] && healthz "$dash_listen"; }; }; then
                        info "server answers /healthz"; return 0
                    fi
                    (( ok_since < 0 )) && ok_since=$t
                    # Without curl (or no answer yet): running 20 s without a restart.
                    if (( ! have_curl && t - ok_since >= 20 )); then info "$SERVICE is running"; return 0; fi
                else
                    ok_since=-1
                fi
                sleep 2; t=$((t + 2))
            done
            warn "$SERVICE did not answer /healthz within ${HEALTH_TIMEOUT}s"
            journalctl -u "$SERVICE" -n 30 --no-pager 2>/dev/null | sed 's/^/    | /' >&2 || true
            return 1 ;;
    esac
    return 0
}

# --- rollback --------------------------------------------------------------
rollback() { # rollback <backup>
    local bk="$1"
    [[ -f "$bk/backup.env" ]] || die "$bk is not a backup made by this script"
    # shellcheck disable=SC1091
    source "$bk/backup.env"
    step "Rolling back to $B_VERSION (${B_COMMIT:0:7}) from $bk"
    MODE="$B_MODE"; REPO="$B_REPO"; OWNER="$(stat -c %U "$REPO")"
    CONFIG="$B_CONFIG"; SERVICE="$B_SERVICE"
    COMPOSE_DIR="$B_COMPOSE_DIR"; COMPOSE_PROJECT="$B_COMPOSE_PROJECT"
    COMPOSE_FILES="$B_COMPOSE_FILES"; COMPOSE_SERVICE="$B_COMPOSE_SERVICE"
    read -r -a DELETED_FILES <<<"$B_DELETED"
    CHANGED_FILES=(x)   # make checkout_to discard whatever is in the tree now
    checkout_to "$B_COMMIT" "$B_BRANCH" "$bk"
    [[ -f "$bk/config.toml" && -n "$CONFIG" ]] && cp -p "$bk/config.toml" "$CONFIG"

    case "$MODE" in
        docker)
            need_compose
            docker tag "$B_ROLLBACK_TAG" "$B_IMAGE_NAME" || die "rollback image $B_ROLLBACK_TAG is gone"
            if [[ -f "$bk/data.tar" ]]; then
                compose stop "$COMPOSE_SERVICE" >/dev/null 2>&1 || true
                local c; c="$(service_container)"
                if [[ -n "$c" ]]; then
                    docker run --rm -i --volumes-from "$c" --user 0 --entrypoint sh "$B_ROLLBACK_TAG" \
                        -c "cd '$DATA_MOUNT' && find . -mindepth 1 -not -path './brew-update*' -delete && tar -xpf -" <"$bk/data.tar" \
                        && info "state restored" || warn "state not restored"
                fi
            fi
            compose up -d --no-build --force-recreate "$COMPOSE_SERVICE" ;;
        systemd)
            systemctl stop "$SERVICE" 9>&- || true
            [[ -f "$bk/data.tar" ]] && tar -xpPf "$bk/data.tar" && info "state restored"
            local f
            for f in "$bk"/bin/*; do
                [[ -f "$f" ]] || continue
                local dest; dest="$(basename "$f" | sed 's#%#/#g')"
                mkdir -p "$(dirname "$dest")"
                cp -p "$f" "$dest"
            done
            systemctl start "$SERVICE" 9>&- ;;
        manual)
            info "manual install: rebuild with  cargo build --release  and restart it yourself" ;;
    esac
    echo "${G}Rolled back to $B_VERSION.${N}"
}


# Where the checkout updates from when nothing is said: the remote branch
# that holds what is checked out (what was installed last), else the
# branch's configured upstream. Sets REMOTE and REMOTE_BRANCH.
guess_upstream() { # guess_upstream <local branch>
    local br="$1" conf_remote conf_branch ref first="" n=0
    conf_remote="$(g config --get "branch.$br.remote" 2>/dev/null || true)"
    conf_branch="$(g config --get "branch.$br.merge" 2>/dev/null || true)"; conf_branch="${conf_branch#refs/heads/}"
    while read -r ref; do
        [[ -n "$ref" && "$ref" != */HEAD ]] || continue
        ref="${ref#refs/remotes/}"
        [[ "$ref" == brew-src-* ]] && continue
        if [[ -n "$conf_remote" && "$ref" == "$conf_remote/${conf_branch:-$br}" ]]; then first="$ref"; n=1; break; fi
        [[ -n "$first" ]] || first="$ref"
        n=$((n + 1))
    done < <(g for-each-ref --contains HEAD --format='%(refname)' refs/remotes 2>/dev/null || true)
    if [[ -n "$first" ]]; then
        REMOTE="${first%%/*}"; REMOTE_BRANCH="${first#*/}"
        (( n > 1 )) && info "several remotes hold this version; following $first (choose with --remote NAME)"
    else
        REMOTE="${conf_remote:-origin}"; REMOTE_BRANCH="${conf_branch:-$br}"
    fi
    return 0
}

# Asked once, at the end of a run somebody started by hand: set up the update
# button of the dashboard? Not without a terminal, not with --yes, and not
# again after a "no".
offer_button() {
    [[ $ASSUME_YES -eq 0 && -t 0 && -t 1 ]] || return 0
    [[ "$MODE" == docker || "$MODE" == systemd ]] || return 0
    [[ -d /run/systemd/system ]] && command -v systemctl >/dev/null 2>&1 || return 0
    [[ ! -f "$ETC_DIR/install.conf" && ! -f "$ETC_DIR/button-declined" ]] || return 0
    local a
    echo
    echo "${B}Update and restart from the dashboard?${N} A small helper on this host then"
    echo "runs this script when an admin clicks \"Update now\" or \"Restart server\"."
    read -r -p "Set it up now? [Y/n] " a || a=n
    if [[ -z "$a" || "$a" == [yYjJ]* ]]; then
        ( install_button ) || warn "the update button was not set up; try again with: sudo $BREW_UPDATE_ORIG --install-button"
    else
        mkdir -p "$ETC_DIR"; : >"$ETC_DIR/button-declined"
        info "not asked again. Later: sudo $BREW_UPDATE_ORIG --install-button"
    fi
    return 0
}

# --- notice for the stations ---------------------------------------------------
# The server passes what is written to brew-update/notice.json on to its
# stations (extension server-notice): they report a planned update or restart
# instead of an outage. The directory is the one of the update button; the
# server makes it when it starts, so this works without the button too.
NOTICE_DIR=""; NOTICE_KIND=""; NOTICE_PHASE=""; NOTICE_START=0
notice_dir() {
    [[ -z "$NOTICE_DIR" ]] || return 0
    local parent=""
    if [[ -f "$ETC_DIR/install.conf" && "$(sed -n 's/^C_REPO=//p' "$ETC_DIR/install.conf")" == "$(printf %q "$REPO")" ]]; then
        NOTICE_DIR="$(. "$ETC_DIR/install.conf" 2>/dev/null; echo "${C_UPDATE_DIR:-}")"
    elif [[ "$MODE" == docker && -n "$CONTAINER" ]]; then
        parent="$(docker inspect -f "{{range .Mounts}}{{if eq .Destination \"$DATA_MOUNT\"}}{{.Source}}{{end}}{{end}}" "$CONTAINER" 2>/dev/null || true)"
    elif [[ "$MODE" == systemd ]]; then
        parent="$DATA_DIR"
    fi
    [[ -z "$parent" ]] || NOTICE_DIR="$parent/brew-update"
    [[ -n "$NOTICE_DIR" && -d "$NOTICE_DIR" ]] || { NOTICE_DIR=""; return 1; }
}
notice() { # notice <update|restart> <building|restarting|done|failed|rolled_back>
    NOTICE_KIND="$1"; NOTICE_PHASE="$2"
    notice_dir || return 0
    local now keep="${UPDATE_DIR:-}"
    now="$(date +%s%3N)"
    [[ "$NOTICE_START" != 0 ]] || NOTICE_START="$now"
    UPDATE_DIR="$NOTICE_DIR"
    printf '{"seq":%s,"started_ms":%s,"kind":"%s","phase":"%s","from":"%s","to":"%s"}\n' "$now" "$NOTICE_START" "$1" "$2" \
        "$(tr -cd 'A-Za-z0-9._+-' <<<"${OLD_VERSION:-}" | head -c 32)" "$(tr -cd 'A-Za-z0-9._+-' <<<"${NEW_VERSION:-}" | head -c 32)" \
        | ud_write notice.json 2>/dev/null || true
    UPDATE_DIR="$keep"
    # The server looks once a second: give it time to tell the stations before it stops.
    [[ "$2" != restarting ]] || sleep 2
    return 0
}

# --- update sources ----------------------------------------------------------
# The repositories this host may update from: $ETC_DIR/sources, one
# "name|url|branch" per line, written only by root on this host. The dashboard
# can choose among them, never add one.
SRC_URL=""; SRC_BRANCH=""
valid_name() { [[ "$1" =~ ^[A-Za-z0-9._-]{1,32}$ ]]; }
source_lookup() { # source_lookup <name> -> SRC_URL, SRC_BRANCH
    local n u b
    [[ -f "$ETC_DIR/sources" ]] || return 1
    while IFS='|' read -r n u b; do
        if [[ "$n" == "$1" ]]; then SRC_URL="$u"; SRC_BRANCH="${b:-main}"; return 0; fi
    done <"$ETC_DIR/sources"
    return 1
}
active_source() { [[ -f "$ETC_DIR/active" ]] && head -n1 "$ETC_DIR/active" || true; }
# The checkout's own remote and branch become the source "default".
ensure_default_source() {
    mkdir -p "$ETC_DIR"; chmod 755 "$ETC_DIR"
    [[ -s "$ETC_DIR/sources" ]] && return 0
    local br url
    br="$(g symbolic-ref -q --short HEAD || echo main)"
    guess_upstream "$br"
    url="$(g remote get-url "$REMOTE" 2>/dev/null || true)"
    [[ -n "$url" ]] || die "the checkout has no git remote to update from"
    echo "default|$url|$REMOTE_BRANCH" >"$ETC_DIR/sources"
    echo default >"$ETC_DIR/active"
}

# --- update button (helper on the host) --------------------------------------
# The server cannot rebuild or restart itself: it runs without rights on the
# host. It only writes one word (check / update / restart) to
# <data dir>/brew-update/request; a systemd path unit on the host sees the file
# and runs this script, which answers in status.json and log.txt there. The
# directory belongs to the server's user, so everything written into it is
# written as that user (a planted symlink cannot make root overwrite a file).
UPDATE_DIR=""
load_install_conf() {
    [[ -f "$ETC_DIR/install.conf" ]] || die "the update button is not set up on this host (sudo ./update.sh --install-button)"
    # shellcheck disable=SC1091
    source "$ETC_DIR/install.conf"
    MODE="$C_MODE"; REPO="$C_REPO"; SERVICE="$C_SERVICE"; CONTAINER="$C_CONTAINER"
    CONFIG="$C_CONFIG"; UPDATE_DIR="$C_UPDATE_DIR"
    [[ -d "$REPO" ]] || die "checkout $REPO is gone; run --install-button again from the new place"
    OWNER="$(stat -c %U "$REPO")"
    # The home whose git login worked when the button was set up.
    if [[ -n "${C_HOME:-}" && -d "$C_HOME" ]]; then export HOME="$C_HOME"; fi
}
# Finds the home directory whose stored git login reaches URL BRANCH without a
# terminal (as the helper runs): the current one, that of the user who called
# sudo, root's. Prints it; fails when none does.
git_login_home() {
    local h seen=""
    for h in "$HOME" "$(getent passwd "${SUDO_USER:-root}" | cut -d: -f6)" "$(getent passwd 0 | cut -d: -f6)"; do
        [[ -n "$h" && -d "$h" && "$seen" != *"|$h|"* ]] || continue
        seen+="|$h|"
        if [[ "$OWNER" == root ]]; then
            env HOME="$h" GIT_TERMINAL_PROMPT=0 git -C "$REPO" ls-remote --exit-code --heads "$1" "$2" >/dev/null 2>&1 </dev/null && { echo "$h"; return 0; }
        else
            as_owner env GIT_TERMINAL_PROMPT=0 git -C "$REPO" ls-remote --exit-code --heads "$1" "$2" >/dev/null 2>&1 </dev/null && { echo "$h"; return 0; }
            return 1
        fi
    done
    return 1
}
ud_run() { # runs a command as the owner of the update directory
    local uid gid
    uid="$(stat -c %u "$UPDATE_DIR")"; gid="$(stat -c %g "$UPDATE_DIR")"
    if [[ "$uid" == 0 ]] || ! command -v setpriv >/dev/null 2>&1; then
        "$@"
    else
        setpriv --reuid "$uid" --regid "$gid" --clear-groups "$@"
    fi
}
ud_write() { # ud_write <name>   (content on stdin)
    # From inside the directory: its owner often cannot reach it by path
    # (a Docker volume lies below /var/lib/docker, closed to everyone but root).
    ( cd "$UPDATE_DIR" && ud_run sh -c 'cat >"$1.tmp" && chmod 644 "$1.tmp" && mv -f "$1.tmp" "$1"' sh "$1" )
}
json_str() { # JSON string of $1
    local v="$1"
    v="${v//\\/\\\\}"; v="${v//\"/\\\"}"; v="${v//$'\t'/ }"; v="${v//$'\r'/}"; v="${v//$'\n'/\\n}"
    printf '"%s"' "$(printf '%s' "$v" | tr -d '\000-\010\013-\037')"
}
now_ms() { echo "$(( $(date +%s) * 1000 ))"; }

# One number or word out of the server's settings.json (never trusted further
# than that: an interval in hours, the name of an allowed source).
setting() { # setting <key>
    [[ -f "$UPDATE_DIR/settings.json" ]] || return 0
    timeout 2 head -c 2048 "$UPDATE_DIR/settings.json" 2>/dev/null | tr -d '\n' \
        | sed -n "s/.*\"$1\"[[:space:]]*:[[:space:]]*\"\\{0,1\\}\\([A-Za-z0-9._-]\\{0,32\\}\\).*/\\1/p"
}

# Writes status.json. Arguments: state action message; the rest comes from
# the ST_* variables (filled from the child's info file).
ST_OLD_VERSION=""; ST_OLD_COMMIT=""; ST_NEW_VERSION=""; ST_NEW_COMMIT=""; ST_COMMITS=""
ST_CHECKED_MS=0; ST_STARTED_MS=0
write_status() { # write_status <state> <action> <message>
    local srcs="" n u b first=1 commits="" line
    if [[ -f "$ETC_DIR/sources" ]]; then
        while IFS='|' read -r n u b; do
            [[ -n "$n" ]] || continue
            [[ $first -eq 1 ]] || srcs+=","
            first=0
            srcs+="{\"name\":$(json_str "$n"),\"url\":$(json_str "$(mask_url "$u")"),\"branch\":$(json_str "${b:-main}")}"
        done <"$ETC_DIR/sources"
    fi
    first=1
    while IFS= read -r line; do
        [[ -n "$line" ]] || continue
        [[ $first -eq 1 ]] || commits+=","
        first=0
        commits+="$(json_str "$line")"
    done <<<"$ST_COMMITS"
    local avail=false
    [[ -n "$ST_NEW_COMMIT" && "$ST_NEW_COMMIT" != "$ST_OLD_COMMIT" ]] && avail=true
    local fin=0
    [[ "$1" == running ]] || fin="$(now_ms)"
    ud_write status.json <<JSON
{"helper":1,"mode":$(json_str "$MODE"),"state":$(json_str "$1"),"action":$(json_str "$2"),"message":$(json_str "$3"),
"started_ms":$ST_STARTED_MS,"finished_ms":$fin,"checked_ms":$ST_CHECKED_MS,
"current_version":$(json_str "$ST_OLD_VERSION"),"current_commit":$(json_str "${ST_OLD_COMMIT:0:7}"),
"new_version":$(json_str "$ST_NEW_VERSION"),"new_commit":$(json_str "${ST_NEW_COMMIT:0:7}"),"available":$avail,
"commits":[$commits],"source":$(json_str "$(active_source)"),"sources":[$srcs]}
JSON
}
read_info() { # read_info <file>: what the child found out
    [[ -s "$1" ]] || return 0
    ST_OLD_VERSION="$(sed -n 's/^OLD_VERSION=//p' "$1" | tail -n1)"
    ST_OLD_COMMIT="$(sed -n 's/^OLD_COMMIT=//p' "$1" | tail -n1)"
    ST_NEW_VERSION="$(sed -n 's/^NEW_VERSION=//p' "$1" | tail -n1)"
    ST_NEW_COMMIT="$(sed -n 's/^NEW_COMMIT=//p' "$1" | tail -n1)"
    ST_COMMITS="$(sed -n 's/^COMMIT=//p' "$1")"
}
# Keeps what the last check found (for a restart, or a run that fails early).
read_old_status() {
    local f="$UPDATE_DIR/status.json" t
    [[ -f "$f" ]] || return 0
    t="$(timeout 2 head -c 65536 "$f" 2>/dev/null | tr -d '\n')" || return 0
    ST_CHECKED_MS="$(sed -n 's/.*"checked_ms":\([0-9]\{1,16\}\).*/\1/p' <<<"$t")"
    ST_CHECKED_MS="${ST_CHECKED_MS:-0}"
}

install_button() {
    [[ -d /run/systemd/system ]] && command -v systemctl >/dev/null 2>&1 \
        || die "the update button needs systemd on this host (it runs the updates); without it, update with: sudo ./update.sh"
    [[ "$MODE" == docker || "$MODE" == systemd ]] || die "the update button needs a Docker Compose or systemd install"
    local parent
    if [[ "$MODE" == docker ]]; then
        parent="$(docker inspect -f "{{range .Mounts}}{{if eq .Destination \"$DATA_MOUNT\"}}{{.Source}}{{end}}{{end}}" "$CONTAINER")"
        [[ -n "$parent" && -d "$parent" ]] || die "container $CONTAINER has no volume at $DATA_MOUNT (see docker-compose.yml: brew-server-data)"
    else
        parent="$DATA_DIR"
        [[ -d "$parent" ]] || die "working directory $parent of $SERVICE not found"
    fi
    UPDATE_DIR="$parent/brew-update"
    if [[ ! -d "$UPDATE_DIR" ]]; then
        local owner
        if [[ "$MODE" == systemd ]]; then
            owner="$(systemctl show -p User --value "$SERVICE" 2>/dev/null)"
            [[ -n "$owner" ]] || owner=root
            owner="$(id -u "$owner"):$(id -g "$owner")"
        else
            owner="$(stat -c %u:%g "$parent")"
        fi
        mkdir "$UPDATE_DIR"; chown "$owner" "$UPDATE_DIR"; chmod 755 "$UPDATE_DIR"
    fi
    ensure_default_source
    # The helper has no terminal: which stored git login reaches the source?
    local git_home="$HOME" login_ok=1
    source_lookup "$(active_source)" || source_lookup default || true
    if [[ -n "${SRC_URL:-}" ]]; then
        git_home="$(git_login_home "$SRC_URL" "$SRC_BRANCH")" || { git_home="$HOME"; login_ok=0; }
    fi
    {
        printf 'C_HOME=%q\n' "$git_home"
        printf 'C_MODE=%q\n' "$MODE"
        printf 'C_REPO=%q\n' "$REPO"
        printf 'C_SERVICE=%q\n' "$SERVICE"
        printf 'C_CONTAINER=%q\n' "$CONTAINER"
        printf 'C_CONFIG=%q\n' "$CONFIG"
        printf 'C_UPDATE_DIR=%q\n' "$UPDATE_DIR"
    } >"$ETC_DIR/install.conf"
    chmod 644 "$ETC_DIR/install.conf"; chmod 600 "$ETC_DIR/sources"

    local script="$REPO/update.sh"
    cat >"$UNIT_DIR/brew-update.service" <<UNIT
[Unit]
Description=brew-server update helper (runs what the dashboard asked for)

[Service]
Type=oneshot
ExecStart=/bin/bash $script --button-run
UNIT
    cat >"$UNIT_DIR/brew-update.path" <<UNIT
[Unit]
Description=brew-server update helper: request from the dashboard

[Path]
PathExists=$UPDATE_DIR/request
Unit=brew-update.service

[Install]
WantedBy=multi-user.target
UNIT
    cat >"$UNIT_DIR/brew-update-check.service" <<UNIT
[Unit]
Description=brew-server update helper: look for a new version

[Service]
Type=oneshot
ExecStart=/bin/bash $script --button-run timer
UNIT
    cat >"$UNIT_DIR/brew-update-check.timer" <<UNIT
[Unit]
Description=brew-server update helper: look for a new version (interval set on the dashboard)

[Timer]
OnBootSec=5min
OnUnitActiveSec=1h
RandomizedDelaySec=5min

[Install]
WantedBy=timers.target
UNIT
    systemctl daemon-reload
    systemctl enable --now brew-update.path brew-update-check.timer >/dev/null
    step "Update button installed"
    info "requests: $UPDATE_DIR/request"
    info "sources:  $ETC_DIR/sources (more with --add-source NAME URL [BRANCH])"
    BUTTON_ACTION=check
    button_run || true
    info "Open the dashboard: Server settings, Software update."
    if [[ $login_ok -eq 0 ]]; then
        warn "git cannot reach $(mask_url "$SRC_URL") without a terminal (private repository, login not stored?)."
        warn "The button will say \"could not log in\". Store the login (git credential helper) and run"
        warn "--install-button again, or allow the source with a read token in its URL:"
        warn "  sudo $BREW_UPDATE_ORIG --add-source NAME https://USER:TOKEN@github.com/OWNER/REPO.git BRANCH"
    fi
}

uninstall_button() {
    if command -v systemctl >/dev/null 2>&1; then
        systemctl disable --now brew-update.path brew-update-check.timer >/dev/null 2>&1 || true
    fi
    rm -f "$UNIT_DIR"/brew-update.service "$UNIT_DIR"/brew-update.path \
          "$UNIT_DIR"/brew-update-check.service "$UNIT_DIR"/brew-update-check.timer
    command -v systemctl >/dev/null 2>&1 && systemctl daemon-reload || true
    if [[ -f "$ETC_DIR/install.conf" ]]; then
        # shellcheck disable=SC1091
        source "$ETC_DIR/install.conf"
        [[ -n "${C_UPDATE_DIR:-}" ]] && rm -f "$C_UPDATE_DIR/status.json" "$C_UPDATE_DIR/log.txt" "$C_UPDATE_DIR/request"
        rm -f "$ETC_DIR/install.conf" "$ETC_DIR/last-check"
        : >"$ETC_DIR/button-declined"   # removed on purpose: do not offer it again
    fi
    step "Update button removed (the allowed sources in $ETC_DIR/sources are kept)"
}

# Runs one request: from the dashboard (request file), the timer, or install.
button_run() {
    load_install_conf
    [[ -d "$UPDATE_DIR" ]] || { echo "update directory $UPDATE_DIR is gone"; return 0; }
    local act="$BUTTON_ACTION" by="dashboard"
    [[ -z "$act" ]] || by="host"
    if [[ -z "$act" ]]; then
        act="$(timeout 2 head -c 64 "$UPDATE_DIR/request" 2>/dev/null | tr -cd 'a-z')" || true
        rm -f "$UPDATE_DIR/request"
    fi
    # The source chosen on the dashboard, if it is an allowed one.
    local want; want="$(setting source)"
    if [[ -n "$want" && "$want" != "$(active_source)" ]] && valid_name "$want" && source_lookup "$want"; then
        echo "$want" >"$ETC_DIR/active"
        rm -f "$ETC_DIR/last-check"
        [[ "$act" == timer ]] && act=check
    fi
    if [[ "$act" == timer ]]; then
        by=timer
        local hours last=0; hours="$(setting check_hours)"
        [[ "$hours" =~ ^[0-9]{1,3}$ ]] || hours=6
        [[ "$hours" -eq 0 ]] && return 0
        [[ -f "$ETC_DIR/last-check" ]] && last="$(head -c 16 "$ETC_DIR/last-check" | tr -cd '0-9')"
        (( $(date +%s) - ${last:-0} >= hours * 3600 - 300 )) || return 0
        act=check
    fi
    case "$act" in check|update|restart) ;; *) echo "ignoring request '$act'"; return 0 ;; esac

    local info log rc=0 args=() msg state
    info="$(mktemp /tmp/brew-update-info.XXXXXX)"
    log="$(mktemp /tmp/brew-update-log.XXXXXX)"
    read_old_status
    # What is running now, before anything is fetched.
    ST_OLD_COMMIT="$(g rev-parse HEAD 2>/dev/null || true)"
    ST_OLD_VERSION="$(version_at HEAD)"
    ST_STARTED_MS="$(now_ms)"
    write_status running "$act" ""
    case "$act" in
        check)   args=(--check) ;;
        update)  args=(--yes) ;;
        restart) args=(--restart --yes) ;;
    esac
    [[ -n "$SERVICE" && "$MODE" == systemd ]] && args+=(--service "$SERVICE")
    [[ -n "$CONTAINER" && "$MODE" == docker ]] && args+=(--container "$CONTAINER")
    args+=(--mode "$MODE" --dir "$REPO" --backup-dir "$BACKUP_ROOT" --timeout "$HEALTH_TIMEOUT")
    echo "[$(date '+%Y-%m-%d %H:%M:%S %Z')] $act (asked by the $by)" >"$log"
    # The log is copied to the update directory while the run goes on.
    ( while sleep 2; do ud_write log.txt <"$log" 2>/dev/null || true; done ) &
    local copier=$!
    BREW_UPDATE_CHILD=1 BREW_INFO_FILE="$info" bash "$BREW_UPDATE_COPY" "${args[@]}" >>"$log" 2>&1 || rc=$?
    kill "$copier" 2>/dev/null || true; wait "$copier" 2>/dev/null || true
    read_info "$info"
    msg="$(sed -n 's/^RESULT=//p' "$info" | tail -n1)"
    if [[ $rc -eq 0 ]]; then
        state=ok
        if [[ "$act" == check ]]; then
            ST_CHECKED_MS="$(now_ms)"; date +%s >"$ETC_DIR/last-check"
        elif [[ "$act" == update && -n "$ST_NEW_COMMIT" ]]; then
            ST_OLD_COMMIT="$ST_NEW_COMMIT"; ST_OLD_VERSION="$ST_NEW_VERSION"; ST_COMMITS=""
            ST_CHECKED_MS="$(now_ms)"; date +%s >"$ETC_DIR/last-check"
        fi
    else
        state=failed
        [[ -n "$msg" ]] || msg="$(grep -E 'ERROR:' "$log" | tail -n1 | sed 's/^.*ERROR:[[:space:]]*//')"
        if [[ "$act" == update ]]; then ST_OLD_COMMIT="$(g rev-parse HEAD 2>/dev/null || true)"; ST_OLD_VERSION="$(version_at HEAD)"; fi
    fi
    ud_write log.txt <"$log" || true
    write_status "$state" "$act" "$msg"
    cat "$log"
    rm -f "$info" "$log"
    return $rc
}

# For --button-run: tells the parent what was found.
note() { [[ -n "${BREW_INFO_FILE:-}" ]] && echo "$1" >>"$BREW_INFO_FILE"; return 0; }

# --- main ------------------------------------------------------------------
if [[ "$MODE" == list ]]; then
    list_backups | while read -r d; do
        v="$(sed -n 's/^B_VERSION=//p' "$d/backup.env" 2>/dev/null)"
        echo "$d  (was ${v:-?})"
    done
    exit 0
fi

case "$ACTION" in
    button-run)
        button_run; exit $? ;;
    uninstall-button)
        uninstall_button; exit 0 ;;
    list-sources)
        [[ -f "$ETC_DIR/sources" ]] || { echo "No sources yet (the checkout's own remote is used)."; exit 0; }
        act="$(active_source)"
        while IFS='|' read -r n u b; do
            [[ -n "$n" ]] && echo "$([[ "$n" == "$act" ]] && echo '*' || echo ' ') $n  $u  ${b:-main}"
        done <"$ETC_DIR/sources"
        exit 0 ;;
    remove-source)
        [[ "${SRC_ARGS[0]}" != "$(active_source)" ]] || die "'${SRC_ARGS[0]}' is the source in use; choose another one first (--source NAME)"
        source_lookup "${SRC_ARGS[0]}" || die "no source '${SRC_ARGS[0]}'"
        grep -v "^${SRC_ARGS[0]}|" "$ETC_DIR/sources" >"$ETC_DIR/sources.new" || true
        mv -f "$ETC_DIR/sources.new" "$ETC_DIR/sources"
        step "Source '${SRC_ARGS[0]}' removed"
        if [[ -f "$ETC_DIR/install.conf" ]]; then BUTTON_ACTION=check; button_run >/dev/null || true; fi
        exit 0 ;;
esac

if [[ $DO_ROLLBACK -eq 1 ]]; then
    [[ -n "$ROLLBACK_FROM" ]] || ROLLBACK_FROM="$(list_backups | tail -n1)"
    [[ -n "$ROLLBACK_FROM" ]] || die "no backup found in $BACKUP_ROOT"
    if [[ $ASSUME_YES -eq 0 ]]; then
        read -r -p "Go back to the state saved in $ROLLBACK_FROM? Newer calls/changes are lost. [y/N] " a
        [[ "$a" == [yYjJ]* ]] || exit 0
    fi
    rollback "$ROLLBACK_FROM"
    exit 0
fi

command -v git >/dev/null 2>&1 || die "git is not installed (apt install git)"
detect
step "Found: $MODE install, checkout $REPO"
case "$MODE" in
    docker)  info "container $CONTAINER (compose project $COMPOSE_PROJECT, service $COMPOSE_SERVICE)" ;;
    systemd) info "service $SERVICE${BIN_PATHS[0]:+, binary ${BIN_PATHS[0]}}" ;;
esac
[[ -n "$CONFIG" ]] && info "config $CONFIG"

case "$ACTION" in
    install-button)
        install_button; exit 0 ;;
    add-source)
        valid_name "${SRC_ARGS[0]}" || die "source name: letters, digits, . _ - (at most 32)"
        [[ "${SRC_ARGS[1]}" =~ ^[^[:space:]\|]+$ && "${SRC_ARGS[2]}" =~ ^[A-Za-z0-9._/-]+$ ]] || die "bad URL or branch"
        ensure_default_source
        g ls-remote --exit-code --heads "${SRC_ARGS[1]}" "${SRC_ARGS[2]}" >/dev/null 2>&1 \
            || die "branch '${SRC_ARGS[2]}' not found at ${SRC_ARGS[1]}"
        grep -v "^${SRC_ARGS[0]}|" "$ETC_DIR/sources" >"$ETC_DIR/sources.new" || true
        echo "${SRC_ARGS[0]}|${SRC_ARGS[1]}|${SRC_ARGS[2]}" >>"$ETC_DIR/sources.new"
        mv -f "$ETC_DIR/sources.new" "$ETC_DIR/sources"; chmod 600 "$ETC_DIR/sources"
        step "Source '${SRC_ARGS[0]}' allowed: ${SRC_ARGS[1]} (${SRC_ARGS[2]})"
        if [[ -f "$ETC_DIR/install.conf" ]]; then BUTTON_ACTION=check; button_run >/dev/null || true; fi
        exit 0 ;;
    restart)
        if [[ $ASSUME_YES -eq 0 ]]; then
            read -r -p "Restart brew-server now? Calls in progress drop. [y/N] " a
            [[ "$a" == [yYjJ]* ]] || exit 0
        fi
        step "Restarting"
        notice restart restarting
        case "$MODE" in
            docker)  compose restart "$COMPOSE_SERVICE" ;;
            systemd) RESTARTS_BEFORE="$(systemctl show -p NRestarts --value "$SERVICE" 2>/dev/null || echo 0)"
                     systemctl restart "$SERVICE" 9>&- ;;
            *) die "manual install: restart it yourself" ;;
        esac
        if health_check; then notice restart "done"; note "RESULT=Restarted."; echo "${G}Restarted.${N}"; exit 0; fi
        note "RESULT=The server did not come up after the restart."
        die "the server did not come up after the restart" ;;
esac

OLD_COMMIT="$(g rev-parse HEAD)"
OLD_BRANCH="$(g symbolic-ref -q --short HEAD || true)"
OLD_VERSION="$(version_at HEAD)"
SWITCH=0   # 1: moving to another source, which need not be a fast-forward
# The source chosen for this install (dashboard or --source) stays in use.
# The choice belongs to one checkout: the one of the update button, or the
# one --source was last used in.
if [[ -z "$SOURCE" && -z "$BRANCH" && -z "$REMOTE" ]]; then
    if [[ -f "$ETC_DIR/install.conf" && "$(sed -n 's/^C_REPO=//p' "$ETC_DIR/install.conf")" == "$(printf %q "$REPO")" ]] \
            || [[ -f "$ETC_DIR/active-repo" && "$(head -n1 "$ETC_DIR/active-repo")" == "$REPO" ]]; then
        SOURCE="$(active_source)"
    fi
fi
if [[ -n "$SOURCE" ]]; then
    source_lookup "$SOURCE" || die "'$SOURCE' is not an allowed update source (see --list-sources, --add-source)"
    REMOTE="brew-src-$SOURCE"
    if g remote get-url "$REMOTE" >/dev/null 2>&1; then
        g remote set-url "$REMOTE" "$SRC_URL"
    else
        g remote add "$REMOTE" "$SRC_URL"
    fi
    REMOTE_BRANCH="$SRC_BRANCH"
    TARGET_BRANCH="${OLD_BRANCH:-brew-update}"
    SWITCH=1
    if [[ "$SOURCE" != "$(active_source)" ]]; then mkdir -p "$ETC_DIR"; echo "$SOURCE" >"$ETC_DIR/active"; fi
    echo "$REPO" >"$ETC_DIR/active-repo"
else
    TARGET_BRANCH="${BRANCH:-$OLD_BRANCH}"
    [[ -n "$TARGET_BRANCH" ]] || die "the checkout is not on a branch (detached HEAD); give one with --branch NAME"
    if [[ -z "$BRANCH" && -z "$REMOTE" ]]; then
        guess_upstream "$TARGET_BRANCH"
    else
        [[ -n "$REMOTE" ]] || REMOTE="$(g config --get "branch.$TARGET_BRANCH.remote" || g config --get "branch.$OLD_BRANCH.remote" || echo origin)"
        REMOTE_BRANCH="$TARGET_BRANCH"
    fi
fi

step "Fetching $REMOTE/$REMOTE_BRANCH ($(mask_url "$(g remote get-url "$REMOTE" 2>/dev/null || echo "?")"))"
if ! FETCH_ERR="$(g fetch -q "$REMOTE" "+refs/heads/$REMOTE_BRANCH:refs/remotes/$REMOTE/$REMOTE_BRANCH" 2>&1)"; then
    [[ -z "$FETCH_ERR" ]] || echo "$FETCH_ERR" | sed -E 's#(://)[^/@ ]*@#\1#g' >&2
    if grep -qiE 'could not read (Username|Password)|Authentication failed|terminal prompts disabled|Permission denied|Repository not found' <<<"$FETCH_ERR"; then
        note "RESULT=Could not log in to the update source (private repository?). On the host: run sudo ./update.sh --install-button again, or allow the source with a read token in its URL."
        die "git could not log in to '$REMOTE' (private repository?).
       Stored login: run  sudo $BREW_UPDATE_ORIG --install-button  again (it finds and remembers it), or
       read token:   sudo $BREW_UPDATE_ORIG --add-source NAME https://USER:TOKEN@github.com/OWNER/REPO.git BRANCH"
    fi
    note "RESULT=Could not reach the update source."
    die "git fetch failed (network? branch '$REMOTE_BRANCH' on '$REMOTE'?)"
fi
NEW_COMMIT="$(g rev-parse "refs/remotes/$REMOTE/$REMOTE_BRANCH")"
NEW_VERSION="$(version_at "$NEW_COMMIT")"
note "OLD_VERSION=$OLD_VERSION"; note "OLD_COMMIT=$OLD_COMMIT"
note "NEW_VERSION=$NEW_VERSION"; note "NEW_COMMIT=$NEW_COMMIT"

FAST_FORWARD=1
if [[ "$NEW_COMMIT" == "$OLD_COMMIT" && "$TARGET_BRANCH" == "$OLD_BRANCH" ]]; then
    echo "${G}Up to date:${N} $OLD_VERSION (${OLD_COMMIT:0:7})"
    note "RESULT=Up to date."
    if [[ $FORCE -eq 0 || $CHECK_ONLY -eq 1 ]]; then
        [[ $CHECK_ONLY -eq 1 ]] || offer_button
        exit 0
    fi
    info "--force: rebuilding anyway"
elif ! g merge-base --is-ancestor "$OLD_COMMIT" "$NEW_COMMIT"; then
    FAST_FORWARD=0
    # A branch rewritten at the source (force-push) is followed when the
    # checkout has nothing of its own: what runs was once on that branch.
    if [[ $SWITCH -eq 0 && "$TARGET_BRANCH" == "$OLD_BRANCH" ]]; then
        while read -r was; do
            if [[ -n "$was" ]] && g merge-base --is-ancestor "$OLD_COMMIT" "$was" 2>/dev/null; then
                info "the branch was rewritten at the source; the checkout has no own commits, following it"
                SWITCH=1
                break
            fi
        done < <(cd "$REPO" && tail -n 50 "$(g rev-parse --git-path "logs/refs/remotes/$REMOTE/$REMOTE_BRANCH")" 2>/dev/null \
                    | awk '{print $1; print $2}' | grep -v '^0*$' | sort -u || true)
    fi
    if [[ $SWITCH -eq 0 ]]; then
        if [[ "$TARGET_BRANCH" == "$OLD_BRANCH" ]]; then
            note "RESULT=The checkout has own commits; update it by hand."
            die "the checkout has commits that are not on $REMOTE/$REMOTE_BRANCH (or the branch was rewritten).
       This script only fast-forwards. Look at:  git -C $REPO log --oneline $REMOTE/$REMOTE_BRANCH..HEAD"
        fi
        if g show-ref -q --verify "refs/heads/$TARGET_BRANCH" \
                && ! g merge-base --is-ancestor "refs/heads/$TARGET_BRANCH" "$NEW_COMMIT"; then
            die "local branch $TARGET_BRANCH has commits that are not on $REMOTE/$REMOTE_BRANCH"
        fi
    fi
fi

if [[ "$NEW_COMMIT" != "$OLD_COMMIT" ]]; then
    if [[ $FAST_FORWARD -eq 1 ]]; then
        echo "${B}Update available:${N} ${OLD_VERSION:-?} (${OLD_COMMIT:0:7}${OLD_BRANCH:+, $OLD_BRANCH}) -> ${NEW_VERSION:-?} (${NEW_COMMIT:0:7}, $REMOTE_BRANCH)"
        range="$OLD_COMMIT..$NEW_COMMIT"
    else
        echo "${B}Other version at the chosen source:${N} ${OLD_VERSION:-?} (${OLD_COMMIT:0:7}) -> ${NEW_VERSION:-?} (${NEW_COMMIT:0:7}, ${SOURCE:-$REMOTE} $REMOTE_BRANCH)"
        range="$(g merge-base "$OLD_COMMIT" "$NEW_COMMIT" 2>/dev/null || echo "$NEW_COMMIT~10")..$NEW_COMMIT"
    fi
    g log --oneline --no-merges "$range" 2>/dev/null | head -n 15 | sed 's/^/    /' || true
    while IFS= read -r line; do note "COMMIT=$line"; done < <(g log --format='%s' --no-merges "$range" 2>/dev/null | head -n 30)
    n="$(g rev-list --count --no-merges "$range" 2>/dev/null || echo 0)"
    (( n > 15 )) && info "... and $((n - 15)) more (see CHANGELOG.md)"
    note "RESULT=Update available."
fi
[[ $CHECK_ONLY -eq 1 ]] && exit 0

if [[ $ASSUME_YES -eq 0 ]]; then
    read -r -p "Update now? The server restarts once (calls in progress drop). [y/N] " a
    [[ "$a" == [yYjJ]* ]] || { echo "Nothing changed."; exit 0; }
fi

notice update building
mkdir -p "$BACKUP_ROOT"
make_backup

step "Updating the checkout to ${NEW_COMMIT:0:7}"
if ! checkout_to "$NEW_COMMIT" "$TARGET_BRANCH" "$BACKUP"; then
    warn "git could not update the checkout; putting it back"
    checkout_to "$OLD_COMMIT" "$OLD_BRANCH" "$BACKUP" || true
    note "RESULT=git could not update the checkout. Nothing was restarted."
    die "update failed, nothing restarted. Backup: $BACKUP"
fi
for f in ${CHANGED_FILES[@]+"${CHANGED_FILES[@]}"}; do
    if [[ "$f" == sample/brew-server.toml ]] && ! g diff --quiet "$OLD_COMMIT" "$NEW_COMMIT" -- "$f"; then
        g diff "$OLD_COMMIT" "$NEW_COMMIT" -- "$f" >"$BACKUP/new-sample-options.diff" || true
        info "your sample/brew-server.toml was kept; the new version changed the example."
        info "new/changed options: $BACKUP/new-sample-options.diff"
    fi
done

rc=0
build_and_restart || rc=$?
if [[ $rc -eq 10 ]]; then
    warn "build failed; the old version is still running"
    checkout_to "$OLD_COMMIT" "$OLD_BRANCH" "$BACKUP" || true
    [[ "$MODE" == docker ]] && docker rmi "$ROLLBACK_TAG" >/dev/null 2>&1 || true
    note "RESULT=The build failed. The old version kept running, nothing was restarted."
    die "update failed, server not restarted. Backup: $BACKUP"
fi

if [[ "$MODE" == manual ]]; then
    echo "${G}Built ${NEW_VERSION}.${N} Restart your brew-server yourself (binary: $REPO/target/release/brew-server)."
    prune_backups
    exit 0
fi

if [[ $rc -eq 0 ]] && health_check; then
    prune_backups
    echo
    echo "${G}${B}brew-server updated: ${OLD_VERSION:-?} -> ${NEW_VERSION:-?}${N}"
    info "backup: $BACKUP   (go back with: sudo $BREW_UPDATE_ORIG --rollback)"
    note "RESULT=Updated from ${OLD_VERSION:-?} to ${NEW_VERSION:-?}."
    notice update "done"
    offer_button
    exit 0
fi

if [[ $NO_ROLLBACK -eq 1 ]]; then
    note "RESULT=The new version did not come up."
    die "the new version did not come up; --no-rollback given, left as it is. Backup: $BACKUP"
fi
warn "the new version did not come up; rolling back"
rollback "$BACKUP"
notice update rolled_back
note "RESULT=Version ${NEW_VERSION:-?} did not start. Rolled back to ${OLD_VERSION:-?}."
die "update to ${NEW_VERSION:-?} failed and was rolled back to ${OLD_VERSION:-?}. Backup and logs: $BACKUP"
