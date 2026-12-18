unit=$1
shift
/usr/bin/nft destroy table "$@"

# A removed unit can look disabled to is-enabled while its link remains.
link="/etc/systemd/system/multi-user.target.wants/$unit"
if [ -L "$link" ]; then
    case $(/usr/bin/readlink -- "$link") in
        "/etc/systemd/system/$unit"|"../$unit")
            /usr/bin/systemctl disable -- "$unit" || :
            [ ! -L "$link" ]
            ;;
    esac
fi
