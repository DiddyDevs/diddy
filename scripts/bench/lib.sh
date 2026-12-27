# source: starts display + dbus
export DISPLAY=:97 VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/lvp_icd.json VK_DRIVER_FILES=/usr/share/vulkan/icd.d/lvp_icd.json DIDDY_NO_UPDATE_CHECK=1 XDG_RUNTIME_DIR=/tmp/xdg-97 HOME=/home/claude/work/home
mkdir -p $XDG_RUNTIME_DIR $HOME; chmod 700 $XDG_RUNTIME_DIR
printf 'RandomPlacement\nNoTitle\nUsePPosition "on"\n' > /tmp/twmrc
[ -e /tmp/.X11-unix/X97 ] || { (setsid Xvfb :97 -screen 0 1280x800x24 -extension Composite -nolisten tcp >/tmp/xvfb.log 2>&1 &); sleep 1.5; (setsid twm -f /tmp/twmrc >/tmp/twm.log 2>&1 &); sleep .5; }
[ -S /tmp/xdg-97/bus ] || { (setsid dbus-daemon --session --address=unix:path=/tmp/xdg-97/bus --nofork --nopidfile >/tmp/dbus.log 2>&1 &); sleep .3; }
export DBUS_SESSION_BUS_ADDRESS=unix:path=/tmp/xdg-97/bus
unset HTTPS_PROXY HTTP_PROXY https_proxy http_proxy ALL_PROXY all_proxy
