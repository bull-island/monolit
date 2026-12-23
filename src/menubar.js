// The menu bar item, in JavaScript for Automation: `osascript` ships with macOS, so nothing is
// installed for it. `monolit menubar run` hands it three arguments: the state file `monolit page`
// writes beside the page, the monolit to run when the page is asked for, and the workspace
// folder's name.
//
// It reads the state file and nothing else: no git, no sync, no monolit until a person clicks.

ObjC.import('Cocoa');

// The page says the same of itself after the same time.
const STALE_SECONDS = 2 * 3600;
const REFRESH_SECONDS = 15;
const FINDINGS_SHOWN = 8;
const LINE_LENGTH = 90;

function ago(seconds) {
  if (seconds < 90) return 'just now';
  if (seconds < 5400) return Math.round(seconds / 60) + ' minutes ago';
  if (seconds < 129600) return Math.round(seconds / 3600) + ' hours ago';
  return Math.round(seconds / 86400) + ' days ago';
}

// Null while there is no state, or none this script can show: one cut short, or one written by
// another version of monolit.
function read(path) {
  const text = ObjC.unwrap(
    $.NSString.stringWithContentsOfFileEncodingError(path, $.NSUTF8StringEncoding, null)
  );
  if (typeof text !== 'string') return null;
  try {
    const state = JSON.parse(text);
    const whole =
      state &&
      typeof state.written === 'number' &&
      typeof state.summary === 'string' &&
      Array.isArray(state.findings) &&
      state.findings.every((finding) => finding && typeof finding.text === 'string');
    return whole ? state : null;
  } catch (error) {
    return null;
  }
}

function colour(level) {
  if (level === 'red') return $.NSColor.systemRedColor;
  if (level === 'orange') return $.NSColor.systemOrangeColor;
  return $.NSColor.secondaryLabelColor;
}

// A dot in the level's colour, then words in whatever colour the menu bar or menu gives them.
function dotted(dot, level, words, font) {
  // The bridge cannot call `initWithString:` on this class; an empty one can be added to.
  const text = $.NSMutableAttributedString.alloc.init;
  text.mutableString.appendString(dot + ' ' + words);
  text.addAttributeValueRange($.NSFontAttributeName, font, $.NSMakeRange(0, text.length));
  text.addAttributeValueRange($.NSForegroundColorAttributeName, colour(level), $.NSMakeRange(0, 1));
  return text;
}

function shortened(words) {
  const plain = words.replace(/`/g, '');
  return plain.length > LINE_LENGTH ? plain.slice(0, LINE_LENGTH - 1) + '…' : plain;
}

function run(argv) {
  const statePath = argv[0];
  const monolit = argv[1];
  const folder = argv[2];

  const app = $.NSApplication.sharedApplication;
  // No Dock icon and no menus of its own.
  app.setActivationPolicy($.NSApplicationActivationPolicyAccessory);
  const item = $.NSStatusBar.systemStatusBar.statusItemWithLength($.NSVariableStatusItemLength);
  const menu = $.NSMenu.alloc.init;
  item.menu = menu;

  // The sync last asked for here, kept so the menu can say it is running and how it ended.
  let syncing = null;

  function launched(words) {
    const task = $.NSTask.alloc.init;
    task.launchPath = monolit;
    task.arguments = $(words);
    try {
      task.launch;
      return task;
    } catch (error) {
      console.log('cannot run ' + monolit + ': ' + error);
      return null;
    }
  }

  function said(words) {
    // With no action a line is greyed and cannot be chosen.
    menu.addItem($.NSMenuItem.alloc.initWithTitleActionKeyEquivalent(words, null, ''));
  }

  function chosen(words, action, handler) {
    const entry = $.NSMenuItem.alloc.initWithTitleActionKeyEquivalent(words, action, '');
    entry.target = handler;
    menu.addItem(entry);
    return entry;
  }

  function opens(words, handler) {
    return chosen(words, 'open:', handler);
  }

  function syncs(running, handler) {
    if (running) {
      said('Syncing…');
      return;
    }
    if (syncing !== null && syncing.terminationStatus !== 0) {
      said('The last sync from here failed: the page or .monolit/menubar.log says why');
    }
    chosen('Sync and refresh', 'syncNow:', handler);
  }

  function show(handler) {
    const state = read(statePath);
    const running = syncing !== null && syncing.isRunning;
    const title = running ? folder + ' …' : folder;
    const barFont = $.NSFont.menuBarFontOfSize(0);
    const menuFont = $.NSFont.menuFontOfSize(0);
    menu.removeAllItems;
    if (state === null) {
      item.button.attributedTitle = dotted('○', 'none', title, barFont);
      item.button.toolTip = folder + ': monolit has written no page yet';
      said(folder + ': no page written yet');
      menu.addItem($.NSMenuItem.separatorItem);
      opens('Write the page and open it', handler);
    } else {
      const age = Date.now() / 1000 - state.written;
      const stale = age > STALE_SECONDS;
      const level = state.red > 0 ? 'red' : state.orange > 0 ? 'orange' : 'none';
      // Hollow once the page is old: what it says may no longer be so, in either direction.
      item.button.attributedTitle = dotted(stale ? '○' : '●', level, title, barFont);
      item.button.toolTip = folder + ': ' + state.summary + ', as of ' + ago(age);
      said(folder + ': ' + state.summary);
      said(
        stale
          ? 'Not written since ' + ago(age) + ': the timer may not be running'
          : 'Written ' + ago(age)
      );
      if (state.findings.length > 0) {
        menu.addItem($.NSMenuItem.separatorItem);
      }
      for (const finding of state.findings.slice(0, FINDINGS_SHOWN)) {
        const entry = opens('', handler);
        entry.attributedTitle = dotted('●', finding.level, shortened(finding.text), menuFont);
        entry.toolTip = finding.text.replace(/`/g, '');
      }
      if (state.findings.length > FINDINGS_SHOWN) {
        said('and ' + (state.findings.length - FINDINGS_SHOWN) + ' more on the page');
      }
      menu.addItem($.NSMenuItem.separatorItem);
      opens('Open the page', handler);
      syncs(running, handler);
    }
    menu.addItem($.NSMenuItem.separatorItem);
    said('monolit menubar remove takes this away');
  }

  ObjC.registerSubclass({
    name: 'MonolitMenuBar',
    methods: {
      'open:': {
        types: ['void', ['id']],
        implementation: function (sender) {
          // It writes the page again before opening it, so a stale one is made current.
          launched(['page', '--open', '--from-menu-bar']);
        },
      },
      'syncNow:': {
        types: ['void', ['id']],
        implementation: function (sender) {
          // It fetches, then writes the page again, which an open tab reloads within a minute.
          syncing = launched(['sync', '--from-menu-bar']);
          show(handler);
        },
      },
      'tick:': {
        types: ['void', ['id']],
        implementation: function (timer) {
          // An error here would otherwise end the item, for launchd to start again each minute.
          try {
            show(handler);
          } catch (error) {
            console.log('cannot show the state: ' + error);
          }
        },
      },
    },
  });
  const handler = $.MonolitMenuBar.alloc.init;
  show(handler);
  $.NSTimer.scheduledTimerWithTimeIntervalTargetSelectorUserInfoRepeats(
    REFRESH_SECONDS,
    handler,
    'tick:',
    null,
    true
  );
  app.run;
}
