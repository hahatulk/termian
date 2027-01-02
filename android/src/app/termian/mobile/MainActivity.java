package app.termian.mobile;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.ActivityNotFoundException;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Intent;
import android.content.res.Configuration;
import android.content.pm.PackageManager;
import android.graphics.Typeface;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.provider.Settings;
import android.text.InputType;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowInsets;
import android.view.WindowManager;
import android.view.inputmethod.InputMethodManager;
import android.widget.ArrayAdapter;
import android.widget.Button;
import android.widget.CheckBox;
import android.widget.EditText;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.PopupMenu;
import android.widget.ScrollView;
import android.widget.TextView;
import android.widget.Toast;
import java.io.File;
import java.util.Arrays;
import org.json.JSONArray;
import org.json.JSONObject;

public final class MainActivity extends Activity {
    static { System.loadLibrary("termian_native"); }

    private static native String nativeCall(String request, byte[] key);
    private static native void applyLanguage(String tag);
    static native String text(String value);
    private int BACKGROUND, ACCENT, MUTED;
    private static final String LOCAL_NETWORK = "android.permission.ACCESS_LOCAL_NETWORK";
    private static final int NETWORK_REQUEST = 11;
    static final int PASSWORD = InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_PASSWORD;
    private final Handler handler = new Handler(Looper.getMainLooper());
    private FrameLayout appFrame, drawer;
    private LinearLayout root, titleBar, body, hosts, console, drawerRows;
    private ScrollView drawerPanel, extraKeys;
    private TextView pageTitle;
    private android.widget.HorizontalScrollView tabStrip;
    private LinearLayout tabButtons, phoneActions, bottomNav, outputPanel, vaultRail;
    private View drawerButton, settingsBack;
    private MobileSettings settings;
    private MobileThemes themePicker;
    private String settingsReturn="vault", previewAction="";
    private boolean rightClickPaste, bellSound, terminalFull;
    private LinearLayout suggestions;
    private android.widget.HorizontalScrollView suggestionStrip;
    private int baseSize=14,lineHeight=138;
    private final java.util.Map<String,Integer> zooms=new java.util.HashMap<>();
    private Button restoreButton;
    private LinearLayout hostEditor;
    private static final int IMPORT_SSH=311, HOST_IMAGE=312, IMPORT_RDP=313, EXPORT_RDP=314;
    private String rdpExport;
    private String hostImage;
    private Button imageButton;
    private LinearLayout imageEditor;
    private java.util.function.BooleanSupplier hostEdited;
    private int terminalBarColor = TermianStyle.BAR;
    private int widthDp;
    private MobileVault vault;
    private MobileDesktop desktop;
    private MobileFiles files;
    private final java.util.Map<String,MobileFiles> backgroundFiles=new java.util.HashMap<>();
    private boolean backgroundConnections, offlineChat;
    private MobileUpdates updates;
    TermianStyle style;
    MobileAppearance look;
    private JSONArray tabs = new JSONArray();
    private String tabId = "", page = "vault", vaultName = "";
    private boolean wide, locked = true, promptOnStart;
    private DeviceAuth deviceAuth;
    private ScrollView privacy;
    private TextView privacyHint;
    private Button privacyAction;
    private TerminalView terminal, secondaryTerminal;
    private LinearLayout terminalSurface, terminalBar, findBar;
    private View assistantButton, vaultChip;
    private View explorerButton, newTabButton;
    private EditText findQuery;
    private String findTab;
    private MobileAssistant assistant;
    private String secondaryId = "";
    private boolean broadcasting;
    private Boolean sideBySide;
    private float splitRatio=0.5f;
    private TextView status, sessionName;
    private Button ctrlButton;
    private AlertDialog question;
    private Runnable pendingNetwork;
    private boolean opened, active, ready, syncing, control, visible;

    static JSONObject obj(Object... values) {
        JSONObject result = new JSONObject();
        try {
            for (int i = 0; i < values.length; i += 2)
                result.put((String) values[i], values[i + 1] == null ? JSONObject.NULL : values[i + 1]);
            return result;
        } catch (org.json.JSONException error) { throw new IllegalArgumentException(error); }
    }

    JSONObject call(String operation, Object... values) {
        return bridge(operation, null, values);
    }

    private JSONObject bridge(String operation, byte[] key, Object... values) {
        try {
            JSONObject request = obj(values);
            request.put("op", operation);
            return new JSONObject(nativeCall(request.toString(), key));
        } catch (org.json.JSONException | NullPointerException e) {
            return obj("error", text("Не удалось получить ответ Termian."));
        }
    }

    @Override public void onCreate(Bundle state) {
        super.onCreate(state);
        applyLanguage(languageTag());
        getWindow().addFlags(WindowManager.LayoutParams.FLAG_SECURE);
        look=new MobileAppearance(this);
        applyAppearance(getResources().getConfiguration());
        style = new TermianStyle(this);
        deviceAuth = new DeviceAuth(this, state);
        promptOnStart = state == null;
        appFrame = new FrameLayout(this);
        root = new LinearLayout(this) {
            @Override protected void onDraw(android.graphics.Canvas canvas) {
                super.onDraw(canvas);
                look.draw(canvas,0,getWidth(),getHeight());
            }
        };
        root.setOrientation(LinearLayout.VERTICAL);
        root.setWillNotDraw(false);
        root.setBackgroundColor(BACKGROUND);
        appFrame.addView(root,new FrameLayout.LayoutParams(-1,-1));
        appFrame.setOnApplyWindowInsetsListener((view, insets) -> {
            if (Build.VERSION.SDK_INT >= 30) {
                android.graphics.Insets bars = insets.getInsets(WindowInsets.Type.systemBars() | WindowInsets.Type.displayCutout());
                android.graphics.Insets ime = insets.getInsets(WindowInsets.Type.ime());
                view.setPadding(bars.left, bars.top, bars.right, Math.max(bars.bottom, ime.bottom));
            } else {
                view.setPadding(insets.getSystemWindowInsetLeft(), insets.getSystemWindowInsetTop(),
                    insets.getSystemWindowInsetRight(), insets.getSystemWindowInsetBottom());
            }
            return Build.VERSION.SDK_INT >= 30 ? WindowInsets.CONSUMED : insets.consumeSystemWindowInsets();
        });
        showPrivacy();
        setContentView(appFrame);
        if (Build.VERSION.SDK_INT >= 33) getOnBackInvokedDispatcher().registerOnBackInvokedCallback(
            android.window.OnBackInvokedDispatcher.PRIORITY_DEFAULT, this::back);
    }

    @Override protected void onSaveInstanceState(Bundle state) {
        super.onSaveInstanceState(state);
        deviceAuth.save(state);
    }

    @Override protected void onResume() {
        super.onResume();
        if (!locked) return;
        refreshPrivacy();
        if (promptOnStart && deviceAuth.secure()) {
            promptOnStart = false;
            deviceAuth.request();
        }
    }

    private void openVault() {
        File data = new File(getNoBackupFilesDir(), "termian");
        try {
            if (!data.isDirectory() && !data.mkdirs()) throw new java.io.IOException(text("Не удалось создать каталог Vault."));
            byte[] key = VaultKey.load(data);
            JSONObject result;
            try { result = bridge("open", key, "root", data.getAbsolutePath()); }
            finally { Arrays.fill(key, (byte) 0); }
            if (result.has("error")) throw new java.io.IOException(result.optString("error"));
            opened = true;
            vaultName=result.optString("vaultName");
            build();
        } catch (Exception e) {
            root.addView(label("Termian", 24, ACCENT));
            root.addView(label(text("Не удалось открыть Vault. Данные не были сброшены."), 16, MUTED));
        }
    }

    @Override public void onStart() {
        super.onStart();
        visible = true;
        resumePolling();
        if (updates != null) updates.start();
    }

    @Override public void onStop() {
        if(desktop!=null) desktop.leave();
        visible = false;
        handler.removeCallbacks(poll);
        if (updates != null) updates.stop();
        super.onStop();
    }

    @Override public void onDestroy() {
        deviceAuth.cancelBiometric();
        handler.removeCallbacksAndMessages(null);
        if (question != null) question.dismiss();
        if (updates != null) updates.close();
        if (opened) call("close");
        super.onDestroy();
    }

    @Override public void onConfigurationChanged(Configuration config) {
        super.onConfigurationChanged(config);
        applyAppearance(config);
        if (opened) {
            boolean docked=filesDocked();
            readWindowWidth();
            resizeDrawer();
            if(docked && !wide && outputPanel==null) page="sftp";
            if(wide && page.equals("sftp") && files.forTerminal(tabId)) page="terminal";
            redrawHosts();
            redrawNavigation();
            arrange();
        }
    }

    private void readWindowWidth() {
        widthDp=getResources().getConfiguration().screenWidthDp;
        wide=widthDp>=720;
    }

    boolean wide() { return wide; }

    int dp(float size) { return Math.round(size * getResources().getDisplayMetrics().density); }

    LinearLayout column() {
        LinearLayout list = new LinearLayout(this);
        list.setOrientation(LinearLayout.VERTICAL);
        return list;
    }

    TextView label(String value, int size, int color) {
        TextView text = style.text(value, size, color, size >= 20 ? 700 : 400);
        text.setPadding(dp(10), dp(8), dp(10), dp(8));
        return text;
    }

    Button button(String text, Runnable action) {
        Button button = new Button(this);
        button.setAllCaps(false);
        button.setText(text);
        button.setMinWidth(dp(48));
        button.setMinHeight(dp(48));
        button.setOnClickListener(v -> action.run());
        button.setTextColor(TermianStyle.TEXT);
        button.setTypeface(style.medium);
        button.setTextSize(13);
        button.setLetterSpacing(0);
        button.setStateListAnimator(null);
        button.setElevation(0);
        style.action(button, TermianStyle.INPUT);
        button.setPadding(dp(12), 0, dp(12), 0);
        return button;
    }

    private void build() {
        readWindowWidth();
        titleBar = new LinearLayout(this);
        titleBar.setGravity(Gravity.CENTER_VERTICAL);
        titleBar.setPadding(dp(4),0,dp(4),0);
        titleBar.setBackgroundColor(TermianStyle.BAR);
        root.addView(titleBar,new LinearLayout.LayoutParams(-1,dp(50)));
        restoreButton=button(text("Restore SSH"),() -> {});
        restoreButton.setVisibility(View.GONE);
        root.addView(restoreButton,new LinearLayout.LayoutParams(-1,dp(44)));

        drawerButton=style.iconAction("menu",text("Open navigation menu"),this::openDrawer);
        settingsBack=style.iconAction("arrow_left",text("Back"),this::back);
        titleBar.addView(drawerButton,new LinearLayout.LayoutParams(dp(48),dp(48)));
        titleBar.addView(settingsBack);
        pageTitle=style.text("",18,TermianStyle.TEXT,700);
        pageTitle.setSingleLine(true);
        pageTitle.setEllipsize(android.text.TextUtils.TruncateAt.END);
        titleBar.addView(pageTitle,new LinearLayout.LayoutParams(0,-2,1));

        tabStrip=new android.widget.HorizontalScrollView(this);
        tabStrip.setHorizontalScrollBarEnabled(false);
        tabStrip.setFillViewport(true);
        tabButtons=new LinearLayout(this);
        tabButtons.setGravity(Gravity.CENTER_VERTICAL);
        tabStrip.addView(tabButtons,new FrameLayout.LayoutParams(-2,-1));
        titleBar.addView(tabStrip,new LinearLayout.LayoutParams(0,-1,1));
        newTabButton=style.iconAction("plus",text("New Tab"),this::newLauncher);
        titleBar.addView(newTabButton);
        phoneActions=new LinearLayout(this);
        titleBar.addView(phoneActions);
        assistantButton=style.iconAction("assistant",text("AI assistant"),this::toggleAssistant);
        titleBar.addView(assistantButton);

        body=new LinearLayout(this);
        root.addView(body,new LinearLayout.LayoutParams(-1,0,1));
        bottomNav=new LinearLayout(this);
        bottomNav.setGravity(Gravity.CENTER_VERTICAL);
        root.addView(bottomNav,new LinearLayout.LayoutParams(-1,dp(76)));
        hosts=column();
        console=column();
        console.setBackgroundColor(TermianStyle.BAR);
        terminalBar=new LinearLayout(this);
        terminalBar.setGravity(Gravity.CENTER_VERTICAL);
        terminalBar.setPadding(dp(12),0,dp(4),0);
        LinearLayout session=column();
        sessionName=style.text("",14,TermianStyle.TEXT,800);
        sessionName.setMaxLines(1);
        sessionName.setEllipsize(android.text.TextUtils.TruncateAt.END);
        session.addView(sessionName);
        status=style.text("",12,TermianStyle.MUTED,400);
        status.setMaxLines(2);
        status.setEllipsize(android.text.TextUtils.TruncateAt.END);
        session.addView(status);
        terminalBar.addView(session,new LinearLayout.LayoutParams(0,-2,1));
        terminalBar.addView(style.iconAction("side_panel",text("Output"),this::toggleOutput));
        console.addView(terminalBar,new LinearLayout.LayoutParams(-1,dp(48)));

        findBar=new LinearLayout(this);
        findBar.setGravity(Gravity.CENTER_VERTICAL);
        findBar.setVisibility(View.GONE);
        findQuery=new EditText(this);
        findQuery.setSingleLine(true);
        findQuery.setTextSize(14);
        findQuery.setTypeface(style.medium);
        findQuery.setTextColor(TermianStyle.TEXT);
        findQuery.setHint(text("Search terminal"));
        findQuery.setHintTextColor(MUTED);
        findQuery.setBackground(style.shape(TermianStyle.INPUT,16));
        findQuery.setPadding(dp(12),0,dp(6),0);
        findQuery.setSaveEnabled(false);
        findQuery.setImeOptions(android.view.inputmethod.EditorInfo.IME_ACTION_SEARCH);
        findQuery.setOnEditorActionListener((v,action,event) -> { find(false,false); return true; });
        findQuery.addTextChangedListener(new android.text.TextWatcher() {
            public void beforeTextChanged(CharSequence s,int a,int b,int c) {}
            public void onTextChanged(CharSequence s,int a,int b,int c) { find(true,true); }
            public void afterTextChanged(android.text.Editable e) {}
        });
        findBar.addView(findQuery,new LinearLayout.LayoutParams(0,dp(44),1));
        findBar.addView(style.iconAction("arrow_left",text("Previous match"),() -> find(true,false)));
        findBar.addView(style.iconAction("arrow_right",text("Next match"),() -> find(false,false)));
        findBar.addView(style.iconAction("close",text("Close"),this::closeFind));
        console.addView(findBar,new LinearLayout.LayoutParams(-1,dp(48)));

        terminal=new TerminalView(this);
        secondaryTerminal=new TerminalView(this);
        applyTerminalSettings(call("terminalSettings"));
        terminalSurface=new LinearLayout(this);
        console.addView(terminalSurface,new LinearLayout.LayoutParams(-1,0,1));
        arrangeTerminals();

        suggestionStrip=new android.widget.HorizontalScrollView(this);
        suggestions=new LinearLayout(this);
        suggestionStrip.addView(suggestions);
        suggestionStrip.setVisibility(View.GONE);
        console.addView(suggestionStrip,new LinearLayout.LayoutParams(-1,dp(44)));
        terminalKeys();

        vault=new MobileVault(this);
        files=new MobileFiles(this);
        updates=new MobileUpdates(this);
        settings=new MobileSettings(this,updates);
        redrawHosts();
        redrawNavigation();
        arrange();
    }

    private Button terminalKey(String title,Runnable run) {
        Button button=button(title,run);
        button.setPadding(0,0,0,0);
        button.setSingleLine(true);
        button.setAutoSizeTextTypeUniformWithConfiguration(9,13,1,android.util.TypedValue.COMPLEX_UNIT_SP);
        style.action(button,0,8);
        return button;
    }

    private void terminalKeys() {
        LinearLayout tools=new LinearLayout(this);
        tools.setGravity(Gravity.CENTER);
        View more=style.iconAction("dots",text("Actions"),TermianStyle.GREEN,40,20,() -> {});
        more.setOnClickListener(this::moreTerminalKeys);
        ctrlButton=terminalKey("Ctrl",() -> setControl(!control));
        explorerButton=style.iconAction("folder",text("SSH Explorer"),TermianStyle.TEXT,40,19,
            () -> files.openTerminal(tabId,explorerButton.getTag().toString()));
        explorerButton.setVisibility(View.GONE);
        View expand=style.iconAction("grid",text("More terminal keys"),TermianStyle.TEXT,40,18,this::toggleKeys);
        View[] actions={
            style.iconAction("terminal",text("Keyboard"),TermianStyle.TEXT,40,19,this::keyboard),
            style.iconAction("assistant",text("AI assistant"),TermianStyle.TEXT,40,19,this::toggleAssistant),
            style.iconAction("workspace",text("Workspace"),TermianStyle.TEXT,40,19,this::workspaceMenu),
            expand,explorerButton,ctrlButton,
            style.iconAction("side_panel",text("Output"),TermianStyle.TEXT,40,19,this::toggleOutput),more
        };
        for(View action:actions) tools.addView(action,new LinearLayout.LayoutParams(0,-1,1));
        console.addView(tools,new LinearLayout.LayoutParams(-1,dp(44)));
        LinearLayout keys=column();
        String[][] rows={
            {"←","↑","↓","→","Esc","Tab","Insert","Delete"},
            {"Home","Pg Up","Pg Dn","End","|",":",";","!"},
            {"~","@","$","*","^","%","=","`"},
            {"<",">","(",")","{","}","[","]"},
            {"F1","F2","F3","F4","F5","F6","F7","F8"},
            {"F9","F10","F11","F12","^C","^W","^R","^D"}
        };
        String[] codes={"left","up","down","right","escape","tab","insert","delete","home","pageup","pagedown","end"};
        for(int i=0;i<rows.length;i++) {
            LinearLayout row=new LinearLayout(this);
            for(int j=0;j<rows[i].length;j++) {
                String label=rows[i][j];
                int index=i*8+j;
                Button key=terminalKey(label,() -> {
                    if(index<codes.length) key(codes[index],null,false,false,false);
                    else if(label.startsWith("F")) key(label.toLowerCase(java.util.Locale.ROOT),null,false,false,false);
                    else if(label.length()==2 && label.startsWith("^")) {
                        String letter=label.substring(1).toLowerCase(java.util.Locale.ROOT);
                        key(letter,letter,true,false,false);
                    } else typed(tabId,label);
                });
                row.addView(key,new LinearLayout.LayoutParams(0,-1,1));
            }
            keys.addView(row,new LinearLayout.LayoutParams(-1,dp(46)));
        }
        extraKeys=new ScrollView(this) {
            @Override protected void onMeasure(int width,int height) {
                int limit=Math.min(dp(276),View.MeasureSpec.getSize(height)/2);
                super.onMeasure(width,View.MeasureSpec.makeMeasureSpec(limit,View.MeasureSpec.AT_MOST));
            }
        };
        extraKeys.addView(keys);
        extraKeys.setVisibility(View.GONE);
        console.addView(extraKeys,new LinearLayout.LayoutParams(-1,-2));
    }

    private void toggleKeys() {
        boolean open=extraKeys.getVisibility()!=View.VISIBLE;
        if(open) {
            terminal.requestFocus();
            ime().hideSoftInputFromWindow(root.getWindowToken(),0);
        }
        extraKeys.setVisibility(open?View.VISIBLE:View.GONE);
    }

    boolean filesDocked() {
        return desktop==null && wide && page.equals("terminal") && files.forTerminal(tabId);
    }

    void useFiles(MobileFiles next) {
        files=next;
        showFiles();
    }

    void showFiles() {
        page(wide && files.forTerminal(tabId) ? "terminal" : "sftp");
    }

    void filesClosed() {
        if(page.equals("terminal")) arrange();
    }

    private void arrange() {
        body.removeAllViews();
        vaultRail=null;
        bottomNavigation();
        if(page.equals("vault")) titleBar.setVisibility(hostEditor!=null && widthDp<900 ? View.GONE : View.VISIBLE);
        if (assistant!=null) {
            body.addView(assistant.view,new LinearLayout.LayoutParams(-1,-1));
            return;
        }
        if (page.equals("vault") && wide && (hostEditor==null || widthDp>=1100)) {
            ScrollView sidebar=new ScrollView(this);
            sidebar.setBackgroundColor(TermianStyle.SIDEBAR);
            sidebar.setFillViewport(true);
            vaultRail=column();
            vaultRail.setPadding(dp(10),dp(12),dp(10),dp(10));
            vault.rail(vaultRail);
            sidebar.addView(vaultRail);
            body.addView(sidebar,new LinearLayout.LayoutParams(dp(Math.min(260,widthDp/4)),-1));
        }
        if (page.equals("settings")) {
            body.addView(settings.view(),new LinearLayout.LayoutParams(-1,-1));
        } else if (page.equals("terminal") && desktop!=null) {
            body.addView(desktop.view,new LinearLayout.LayoutParams(-1,-1));
        } else if (page.equals("terminal")) {
            if(outputPanel==null || wide) {
                arrangeTerminals();
                body.addView(console,new LinearLayout.LayoutParams(0,-1,1));
            }
            if(outputPanel!=null) {
                body.addView(outputPanel,new LinearLayout.LayoutParams(wide?dp(Math.min(360,widthDp*2/5)):-1,-1));
            } else if(filesDocked()) {
                files.arrange(false);
                body.addView(files.view,new LinearLayout.LayoutParams(dp(Math.min(460,Math.max(316,widthDp*2/5))),-1));
            }
        } else if (page.equals("sftp")) {
            files.arrange(wide);
            body.addView(files.view,new LinearLayout.LayoutParams(-1,-1));
        } else if (page.equals("vault") && hostEditor!=null) {
            if (widthDp>=900) {
                body.addView(hosts,new LinearLayout.LayoutParams(0,-1,1));
                body.addView(hostEditor,new LinearLayout.LayoutParams(dp(420),-1));
            } else body.addView(hostEditor,new LinearLayout.LayoutParams(-1,-1));
        } else {
            body.addView(hosts,new LinearLayout.LayoutParams(0,-1,1));
        }
    }

    void showOutput(LinearLayout panel) {
        ime().hideSoftInputFromWindow(root.getWindowToken(),0);
        extraKeys.setVisibility(View.GONE);
        outputPanel=panel;
        arrange();
        if(panel==null) terminal.requestFocus();
    }

    private void toggleOutput() {
        if(outputPanel==null) new TerminalPanel(this,tabId).show();
        else showOutput(null);
    }

    private void arrangeTerminals() {
        terminalSurface.removeAllViews();
        boolean split = !secondaryId.isEmpty();
        boolean sideBySide=this.sideBySide==null?wide:this.sideBySide;
        terminalSurface.setOrientation(sideBySide ? LinearLayout.HORIZONTAL : LinearLayout.VERTICAL);
        terminal.tag(tabId, false);
        secondaryTerminal.tag(secondaryId, true);
        if (split) {
            LinearLayout.LayoutParams first=new LinearLayout.LayoutParams(sideBySide?0:-1,sideBySide?-1:0,splitRatio);
            LinearLayout.LayoutParams second=new LinearLayout.LayoutParams(sideBySide?0:-1,sideBySide?-1:0,1-splitRatio);
            terminalSurface.addView(terminal,first);
            View line = new View(this);
            line.setBackgroundColor(TermianStyle.INPUT);
            line.setContentDescription(text("Split view"));
            line.setOnTouchListener((v,e) -> {
                if(e.getActionMasked()==android.view.MotionEvent.ACTION_MOVE) {
                    int[] xy=new int[2];
                    terminalSurface.getLocationOnScreen(xy);
                    float ratio=sideBySide?(e.getRawX()-xy[0])/terminalSurface.getWidth():
                        (e.getRawY()-xy[1])/terminalSurface.getHeight();
                    splitRatio=Math.max(0.2f,Math.min(0.8f,ratio));
                    first.weight=splitRatio;
                    second.weight=1-splitRatio;
                    terminalSurface.requestLayout();
                }
                return true;
            });
            terminalSurface.addView(line,new LinearLayout.LayoutParams(sideBySide ? dp(12) : -1,sideBySide ? -1 : dp(12)));
            terminalSurface.addView(secondaryTerminal,second);
        } else terminalSurface.addView(terminal,new LinearLayout.LayoutParams(-1,-1));
    }

    private void openFind() {
        if (locked || !active) return;
        extraKeys.setVisibility(View.GONE);
        findTab=tabId;
        terminalBar.setVisibility(View.GONE);
        findBar.setVisibility(View.VISIBLE);
        findQuery.requestFocus();
        ime().showSoftInput(findQuery,InputMethodManager.SHOW_IMPLICIT);
    }

    private void find(boolean previous, boolean incremental) {
        if (locked || findBar.getVisibility()!=View.VISIBLE) return;
        String query=value(findQuery);
        if (!tabId.equals(findTab)) return;
        boolean found=call("terminalFind","id",findTab,"query",query,"previous",previous,
            "incremental",incremental).optBoolean("found");
        findQuery.setTextColor(found || query.isEmpty() ? TermianStyle.TEXT : TermianStyle.ERROR);
        if (!found && !incremental && !query.isEmpty()) toast("No results");
    }

    private void closeFind() {
        if (findBar.getVisibility()!=View.VISIBLE) return;
        findQuery.setText("");
        findBar.setVisibility(View.GONE);
        updateSessionBar();
        ime().hideSoftInputFromWindow(root.getWindowToken(),0);
        terminal.requestFocus();
    }

    private void toggleAssistant() {
        if (assistant!=null) { hideAssistant(); return; }
        if (locked || page.equals("terminal") && !ready) return;
        ime().hideSoftInputFromWindow(root.getWindowToken(),0);
        terminal.clearFocus();
        setControl(false);
        if(desktop!=null) desktop.leave();
        MobileAssistant panel=new MobileAssistant(this,page.equals("terminal") ? tabId : page.equals("sftp") ? files.chatId() : "");
        if (!panel.available()) return;
        assistant=panel;
        arrange();
    }

    boolean currentAssistant(MobileAssistant panel) {
        return visible && !locked && assistant==panel && (panel.id.isEmpty() || page.equals("sftp") && panel.id.equals(files.chatId()) || ready && page.equals("terminal") && panel.id.equals(tabId));
    }

    void hideAssistant() {
        if (assistant==null) return;
        if(assistant.id.isEmpty()) offlineChat=assistant.pending();
        assistant=null;
        ime().hideSoftInputFromWindow(root.getWindowToken(),0);
        arrange();
        if(page.equals("terminal") && desktop==null) terminal.requestFocus();
    }

    void desktopFullscreen(boolean enabled) {
        titleBar.setVisibility(enabled ? View.GONE : View.VISIBLE);
        if(Build.VERSION.SDK_INT>=30) {
            android.view.WindowInsetsController controller=getWindow().getInsetsController();
            if(controller==null) return;
            if(enabled) controller.hide(WindowInsets.Type.systemBars());
            else controller.show(WindowInsets.Type.systemBars());
        }
    }

    private void bindDesktop() {
        if(desktop!=null) desktop.leave();
        desktop=null;
        for(int i=0;i<tabs.length();i++) {
            JSONObject tab=tabs.optJSONObject(i);
            if(tab!=null && tabId.equals(tab.optString("id")) && tab.has("desktop")) {
                desktop=new MobileDesktop(this,tab);
                break;
            }
        }
    }

    private void newLauncher() { page("new"); }

    void page(String value) {
        closeDrawer();
        if(terminalFull && !value.equals("terminal")) terminalFullscreen();
        outputPanel=null;
        if(page.equals("terminal") && desktop!=null) desktop.leave();
        if (page.equals("terminal")) {
            closeFind();
            extraKeys.setVisibility(View.GONE);
        }
        if (assistant!=null) {
            if(assistant.id.isEmpty()) offlineChat=assistant.pending();
            assistant=null;
            ime().hideSoftInputFromWindow(root.getWindowToken(),0);
        }
        if (page.equals("settings") && !value.equals("settings")) updates.detach();
        if (page.equals("sftp") && !value.equals("sftp")) files.closePreview();
        if (!value.equals("terminal")) ime().hideSoftInputFromWindow(root.getWindowToken(),0);
        if(page.equals("vault")) titleBar.setVisibility(View.VISIBLE);
        page=value;
        redrawHosts();
        redrawNavigation();
        arrange();
        if (page.equals("terminal") && desktop==null) terminal.requestFocus();
    }

    int terminalTint(int amount) {
        return TermianStyle.tint(terminalBarColor,amount);
    }

    private void redrawNavigation() {
        boolean inTerminal=page.equals("terminal");
        boolean inVault=page.equals("vault");
        boolean inSettings=page.equals("settings");
        boolean launcher=page.equals("new");
        boolean phoneVault=inVault && !wide;
        int bar=inTerminal ? terminalBarColor : phoneVault || launcher && !wide ? TermianStyle.BG : TermianStyle.BAR;
        titleBar.setBackgroundColor(bar);
        getWindow().setStatusBarColor(bar);
        console.setBackgroundColor(terminalBarColor);
        if(inTerminal) findQuery.setBackground(style.shape(terminalTint(26),16));
        boolean back=inSettings || !wide && (inTerminal || inVault && vault.inGroup());
        drawerButton.setVisibility(back ? View.GONE : View.VISIBLE);
        settingsBack.setVisibility(back ? View.VISIBLE : View.GONE);
        assistantButton.setVisibility(!inVault && !inSettings && (!inTerminal || desktop!=null && ready) ? View.VISIBLE : View.GONE);
        phoneActions.setVisibility(phoneVault ? View.VISIBLE : View.GONE);
        boolean vaultSelector=inVault && (wide || vault.showingHosts()) || wide && inTerminal;
        if(vaultChip!=null) {
            titleBar.removeView(vaultChip);
            vaultChip=null;
        }
        if(vaultSelector) {
            LinearLayout chip=style.tool("vaults",vaultName.isEmpty()?text("Vaults"):vaultName,
                wide ? TermianStyle.INPUT : 0,() -> {
                    if(inVault) confirmDiscard(this::switchVault);
                    else page("vault");
                });
            if(inVault) chip.addView(style.icon("caret_down",TermianStyle.TEXT),new LinearLayout.LayoutParams(dp(12),dp(12)));
            TextView label=(TextView)chip.getChildAt(1);
            label.setPadding(dp(8),0,dp(8),0);
            label.setTextSize(wide?14:16);
            label.setTypeface(style.bold);
            label.setMaxWidth(dp(Math.max(32,Math.min(150,widthDp-238))));
            ((android.widget.ImageView)chip.getChildAt(0)).setColorFilter(TermianStyle.TEXT);
            vaultChip=chip;
            titleBar.addView(chip,2,new LinearLayout.LayoutParams(-2,dp(wide?38:46)));
        }
        pageTitle.setText(vaultSelector ? "" : inSettings ? settings.title() : page.equals("sftp") ? "SFTP" :
            launcher ? text(wide?"New Tab":"Sessions") : vault.sectionTitle());
        boolean showTabs=!inSettings && (wide || inTerminal);
        tabStrip.setVisibility(showTabs ? View.VISIBLE : View.GONE);
        pageTitle.setVisibility(showTabs ? View.GONE : View.VISIBLE);
        newTabButton.setVisibility(showTabs ? View.VISIBLE : View.GONE);
        if(showTabs) {
            tabButtons.removeAllViews();
            for(int i=0;i<tabs.length();i++) {
                JSONObject tab=tabs.optJSONObject(i);
                if(tab==null) continue;
                String id=tab.optString("id");
                String icon=tab.optBoolean("pinned")?"bookmark_filled":tab.has("desktop")?tab.optString("desktop").toLowerCase(java.util.Locale.ROOT):"terminal";
                View chip=addTab(icon,tab,inTerminal && tabId.equals(id));
                chip.setOnLongClickListener(v -> { new TerminalPanel(this,id).tabs(tab); return true; });
                chip.setOnGenericMotionListener((v,e) -> {
                    if(e.getActionMasked()!=android.view.MotionEvent.ACTION_BUTTON_PRESS || e.getActionButton()!=android.view.MotionEvent.BUTTON_TERTIARY) return false;
                    closeTab(id);
                    return true;
                });
            }
        }
    }

    private View addTab(String icon,JSONObject info,boolean selected) {
        String id=info.optString("id");
        int flag=info.optInt("flag",-1);
        int color=selected ? TermianStyle.GREEN : TermianStyle.MUTED;
        int background=selected ? TermianStyle.CONNECTING : page.equals("terminal") ? terminalTint(16) : TermianStyle.INPUT;
        LinearLayout tab=new LinearLayout(this);
        tab.setGravity(Gravity.CENTER_VERTICAL);
        tab.setPadding(dp(10),0,dp(selected?0:12),0);
        tab.addView(style.icon(icon,color),new LinearLayout.LayoutParams(dp(16),dp(16)));
        TextView label=style.text(info.optString("label"),13,color,500);
        label.setSingleLine(true);
        label.setEllipsize(android.text.TextUtils.TruncateAt.END);
        label.setPadding(dp(8),0,0,0);
        tab.addView(label,new LinearLayout.LayoutParams(0,-2,1));
        if(flag>=0) tab.addView(style.flag(flag),new LinearLayout.LayoutParams(dp(16),dp(12)));
        if(selected) {
            View actions=style.iconAction("dots",text("Actions"),color,38,16,() -> new TerminalPanel(this,id).tabs(info));
            actions.setRotation(90);
            tab.addView(actions,new LinearLayout.LayoutParams(dp(38),dp(38)));
        }
        tab.setSelected(selected);
        style.action(tab,background,9);
        tab.setOnClickListener(v -> selectTab(id));
        int width=wide ? 172 : Math.max(130,Math.min(228,widthDp-158));
        LinearLayout.LayoutParams slot=new LinearLayout.LayoutParams(dp(width),dp(40));
        slot.rightMargin=dp(6);
        tabButtons.addView(tab,slot);
        if(selected) tab.post(() -> {
            if(tab.getParent()==tabButtons) tab.requestRectangleOnScreen(new android.graphics.Rect(0,0,tab.getWidth(),tab.getHeight()),true);
        });
        return tab;
    }

    private void bottomNavigation() {
        bottomNav.removeAllViews();
        boolean visible=!wide && assistant==null && hostEditor==null &&
            (page.equals("vault") || page.equals("new") || page.equals("settings") && settings.atRoot());
        bottomNav.setVisibility(visible?View.VISIBLE:View.GONE);
        if(!visible) return;
        bottomNav.setBackgroundColor(TermianStyle.BAR);
        bottomNav.addView(style.destination("vaults",text("Vaults"),page.equals("vault"),() -> {
            if(page.equals("vault")) openDrawer();
            else page("vault");
        }),new LinearLayout.LayoutParams(0,-1,1));
        bottomNav.addView(style.destination("terminal",text("Sessions"),page.equals("new"),this::newLauncher),
            new LinearLayout.LayoutParams(0,-1,1));
        bottomNav.addView(style.destination("gear",text("Settings"),page.equals("settings"),this::openSettings),
            new LinearLayout.LayoutParams(0,-1,1));
    }

    private void openDrawer() {
        if(drawer!=null || locked) return;
        ime().hideSoftInputFromWindow(root.getWindowToken(),0);
        drawer=new FrameLayout(this);
        View scrim=new View(this);
        scrim.setBackgroundColor(0x99000000);
        scrim.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        scrim.setOnClickListener(v -> closeDrawer());
        drawer.addView(scrim,new FrameLayout.LayoutParams(-1,-1));

        drawerPanel=new ScrollView(this);
        drawerPanel.setBackgroundColor(TermianStyle.SIDEBAR);
        drawerPanel.setFillViewport(true);
        drawerPanel.setFocusableInTouchMode(true);
        drawerPanel.setClickable(true);
        drawerRows=column();
        drawerRows.setPadding(dp(8),dp(8),dp(8),dp(12));
        drawerPanel.addView(drawerRows,new FrameLayout.LayoutParams(-1,-2));
        drawer.addView(drawerPanel,new FrameLayout.LayoutParams(drawerWidth(),-1,Gravity.LEFT));

        root.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO_HIDE_DESCENDANTS);
        root.setDescendantFocusability(ViewGroup.FOCUS_BLOCK_DESCENDANTS);
        appFrame.addView(drawer,new FrameLayout.LayoutParams(-1,-1));
        drawerMenu();
        drawerPanel.requestFocus();
    }

    private int drawerWidth() { return dp(Math.min(320,Math.max(160,widthDp-48))); }

    private void resizeDrawer() {
        if(drawerPanel!=null) drawerPanel.setLayoutParams(new FrameLayout.LayoutParams(drawerWidth(),-1,Gravity.LEFT));
    }

    private void closeDrawer() {
        if(drawer==null) return;
        appFrame.removeView(drawer);
        drawer=null;
        drawerPanel=null;
        drawerRows=null;
        root.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_AUTO);
        root.setDescendantFocusability(ViewGroup.FOCUS_BEFORE_DESCENDANTS);
    }

    private void drawerMenu() {
        if(drawerRows==null) return;
        int offset=drawerPanel.getScrollY();
        drawerRows.removeAllViews();
        LinearLayout header=new LinearLayout(this);
        header.setGravity(Gravity.CENTER_VERTICAL);
        header.addView(label("Termian",20,ACCENT),new LinearLayout.LayoutParams(0,-2,1));
        header.addView(style.iconAction("close",text("Close navigation menu"),this::closeDrawer));
        drawerRows.addView(header);
        JSONArray entries=settings.appItems();
        for (int i=0;i<entries.length();i++) {
            JSONObject item=entries.optJSONObject(i);
            String title=text(item.optString("title"));
            switch (item.optString("id")) {
                case "settings": drawerEntry(drawerRows,"dots",title,false,this::openSettings,null); break;
                case "vaults": drawerEntry(drawerRows,"vaults",title,page.equals("vault"),() -> page("vault"),null); break;
                case "sftp": drawerEntry(drawerRows,"sftp",title,page.equals("sftp"),() -> page("sftp"),null); break;
                case "quit": drawerEntry(drawerRows,"close",title,false,this::quit,null); break;
            }
        }
        drawerRows.addView(label(text("Vault"),12,MUTED));
        drawerEntry(drawerRows,"vaults",vaultName,false,this::switchVault,null);
        vault.addSections(drawerRows,page.equals("vault"));
        drawerRows.addView(label(text("Sessions"),12,MUTED));
        drawerEntry(drawerRows,"plus",text("New Tab"),page.equals("new"),this::newLauncher,null);
        drawerEntry(drawerRows,"terminal",text("Local Terminal"),false,this::localTerminal,null);
        for(int i=0;i<tabs.length();i++) {
            JSONObject tab=tabs.optJSONObject(i);
            if(tab==null) continue;
            String id=tab.optString("id");
            drawerEntry(drawerRows,"terminal",tab.optString("label"),page.equals("terminal") && id.equals(tabId),
                () -> selectTab(id),() -> closeTab(id));
            int flag=tab.optInt("flag",-1);
            if(flag>=0) ((LinearLayout)drawerRows.getChildAt(drawerRows.getChildCount()-1)).addView(style.flag(flag),1,new LinearLayout.LayoutParams(dp(16),dp(12)));
        }

        drawerRows.addView(label(text("Application"),12,MUTED));
        drawerEntry(drawerRows,"assistant",text("AI assistant"),false,this::toggleAssistant,null);
        drawerEntry(drawerRows,"cloud_sync",text("Sync"),false,this::cloudMenu,null);
        drawerEntry(drawerRows,"privacy_lock",text("Lock"),false,this::lock,null);
        if(offset>0) {
            ScrollView panel=drawerPanel;
            panel.post(() -> { if(panel==drawerPanel) panel.scrollTo(0,offset); });
        }
    }

    void drawerEntry(LinearLayout items, String icon, String title, boolean selected, Runnable action, Runnable close) {
        LinearLayout row=new LinearLayout(this);
        row.setGravity(Gravity.CENTER_VERTICAL);
        row.addView(style.section(icon,title,selected,() -> { closeDrawer(); action.run(); }),
            new LinearLayout.LayoutParams(0,-1,1));
        if(close!=null) row.addView(style.iconAction("close",text("Close")+" "+title,TermianStyle.MUTED,48,14,() -> {
            closeDrawer();
            close.run();
        }));
        items.addView(row,new LinearLayout.LayoutParams(-1,dp(48)));
    }

    private void switchVault() {
        if(files!=null && !files.canSwitchVault()) {
            toast(text("Finish the file operation before switching Vaults."));
            return;
        }
        if (syncing) { toast(text("Cloud operation in progress.")); return; }
        confirmDiscard(this::showVaultPicker);
    }

    private void showVaultPicker() {
        JSONObject info=call("vaultList");
        JSONArray local=info.optJSONArray("entries");
        if (local==null) { toast(info.optString("error")); return; }
        java.util.ArrayList<String> ids=new java.util.ArrayList<>();
        ArrayAdapter<String> names=new ArrayAdapter<>(this,android.R.layout.select_dialog_singlechoice);
        for (int i=0;i<local.length();i++) {
            JSONObject entry=local.optJSONObject(i);
            ids.add(entry.optString("id"));
            names.add(entry.optString("name"));
        }
        int current=ids.indexOf(info.optString("selected"));
        AlertDialog picker=new AlertDialog.Builder(this).setTitle(text("Switch Vault"))
            .setSingleChoiceItems(names,current,(d,index) -> {
                AlertDialog dialog=(AlertDialog)d;
                if (index==current) { dialog.dismiss(); return; }
                JSONObject result=call("vaultSelect","id",ids.get(index));
                if (!result.optBoolean("pending")) {
                    if (changeVault(result)) dialog.dismiss();
                    else dialog.getListView().setItemChecked(current,true);
                    return;
                }
                dialog.setTitle(text("Opening vault…"));
                dialog.getListView().setEnabled(false);
                dialog.getButton(AlertDialog.BUTTON_POSITIVE).setEnabled(false);
                pollVaultPicker(dialog, opened -> {
                    if (changeVault(opened)) dialog.dismiss();
                    else {
                        dialog.setTitle(text("Switch Vault"));
                        dialog.getListView().setEnabled(true);
                        dialog.getListView().setItemChecked(current,true);
                        dialog.getButton(AlertDialog.BUTTON_POSITIVE).setEnabled(true);
                    }
                });
            }).setNegativeButton(text("Cancel"),null)
            .setPositiveButton(text("Create Vault"),(d,w) -> createVault())
            .setOnDismissListener(d -> call("vaultPickerClose")).show();
        if (info.optBoolean("cloud")) allowNetwork(() -> {
            if (!picker.isShowing()) return;
            JSONObject started=call("vaultDiscover");
            if (started.has("error")) { toast(started.optString("error")); return; }
            picker.setTitle(text("Checking…"));
            pollVaultPicker(picker, result -> {
                picker.setTitle(text("Switch Vault"));
                JSONArray entries=result.optJSONArray("entries");
                if (entries==null) { toast(result.optString("error")); return; }
                for (int i=0;i<entries.length();i++) {
                    JSONObject entry=entries.optJSONObject(i);
                    ids.add(entry.optString("id"));
                    names.add(entry.optString("name"));
                }
            });
        });
    }

    private void pollVaultPicker(AlertDialog dialog, java.util.function.Consumer<JSONObject> done) {
        if (!dialog.isShowing() || isFinishing() || isDestroyed() || locked) return;
        if (visible) {
            JSONObject result=call("vaultPickerPoll");
            if (!result.optBoolean("pending")) { done.accept(result); return; }
        }
        handler.postDelayed(() -> pollVaultPicker(dialog,done),150);
    }

    private void createVault() {
        LinearLayout form=column();
        EditText name=field(form,text("Vault name"),"",InputType.TYPE_CLASS_TEXT);
        AlertDialog dialog=new AlertDialog.Builder(this).setTitle(text("Create Vault")).setView(form)
            .setNegativeButton(text("Cancel"),null).setPositiveButton(text("Create Vault"),null).show();
        dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(view -> {
            if(files!=null && !files.canSwitchVault()) {
                toast(text("Finish the file operation before switching Vaults."));
                return;
            }
            if(changeVault(call("vaultCreate","name",value(name)))) dialog.dismiss();
        });
    }

    private boolean changeVault(JSONObject result) {
        if(result.optBoolean("unchanged")) return true;
        if(result.has("error")) { toast(result.optString("error")); return false; }
        vaultName=result.optString("vaultName");
        pendingNetwork=null;
        hostEditor=null;
        hostEdited=null;
        restoreButton.setVisibility(View.GONE);
        zooms.clear();
        if(files.polling) backgroundFiles.put(result.optString("previous"),files);
        tabs=result.optJSONArray("tabs");
        tabId=fieldValue(result,"selected");
        bindDesktop();
        secondaryId=fieldValue(result,"secondary");
        broadcasting=result.optBoolean("broadcast");
        backgroundConnections=result.optBoolean("background");
        active=!tabId.isEmpty();
        setControl(false);
        updateTerminalTab();
        terminal.clear();
        secondaryTerminal.clear();
        vault=new MobileVault(this);
        applyTerminalSettings(call("terminalSettings"));
        vault.forwarding=result.optBoolean("forwarding");
        files=backgroundFiles.remove(result.optString("vaultId"));
        if(files==null) files=new MobileFiles(this);
        page("vault");
        return true;
    }

    void showVaultSection(Runnable select) {
        confirmDiscard(() -> {
            hostEditor=null;
            hostEdited=null;
            select.run();
            page("vault");
        });
    }

    private void copySelection(String id) {
        if (locked) return;
        String value=fieldValue(call("terminalSelection","id",id,"action","copy"),"text");
        if (value.length()>262144) toast("Select less text to copy.");
        else if (!value.isEmpty()) getSystemService(ClipboardManager.class).setPrimaryClip(ClipData.newPlainText(text("Terminal"),value));
    }

    void selectionMenu(View anchor,String id) {
        if (locked || !page.equals("terminal")) return;
        PopupMenu menu=new PopupMenu(this,anchor);
        menu.getMenu().add(text("Copy")).setOnMenuItemClickListener(v -> {
            copySelection(id);
            return true;
        });
        menu.getMenu().add(text("Select All")).setOnMenuItemClickListener(v -> {
            if (!locked) {
                call("terminalSelection","id",id,"action","all");
                anchor.post(() -> selectionMenu(anchor,id));
            }
            return true;
        });
        menu.getMenu().add(text("Clear selection")).setOnMenuItemClickListener(v -> {
            if (!locked) call("terminalSelection","id",id,"action","clear");
            return true;
        });
        menu.show();
    }

    private void moreTerminalKeys(View anchor) {
        PopupMenu menu=new PopupMenu(this,anchor);
        menu.getMenu().add(text("Find in terminal")).setOnMenuItemClickListener(v -> {openFind();return true;});
        menu.getMenu().add(text("More terminal keys")).setOnMenuItemClickListener(v -> {toggleKeys();return true;});
        for(String[] item : new String[][] {{"Esc","escape"},{"Tab","tab"},{"Enter","enter"}})
            menu.getMenu().add(item[0]).setOnMenuItemClickListener(v -> { key(item[1],null,false,false,false); return true; });
        menu.getMenu().add(text("Select All")).setOnMenuItemClickListener(v -> {
            call("terminalSelection","id",tabId,"action","all");
            selectionMenu(terminal,tabId);
            return true;
        });
        menu.getMenu().add(text("Paste")).setOnMenuItemClickListener(v -> { paste(); return true; });
        menu.show();
    }

    JSONArray terminalTabs() { return tabs; }

    void updateHosts(JSONObject response) {
        if (response.has("error")) toast(response.optString("error"));
        else refreshVault();
    }

    private void redrawHosts() {
        if(page.equals("new") || page.equals("vault")) {
            hosts.removeAllViews();
            if(page.equals("new")) vault.launcher(hosts);
            else {
                vault.render(hosts,phoneActions);
                if(vaultRail!=null) vault.rail(vaultRail);
            }
        }
        if(page.equals("sftp") && files!=null) files.refreshChooser();
    }

    void allowNetwork(Runnable action) {
        if (Build.VERSION.SDK_INT < 37 || checkSelfPermission(LOCAL_NETWORK) == PackageManager.PERMISSION_GRANTED) {
            action.run();
        } else if (pendingNetwork == null) {
            pendingNetwork = action;
            requestPermissions(new String[]{LOCAL_NETWORK}, NETWORK_REQUEST);
        }
    }

    @Override public void onRequestPermissionsResult(int code, String[] permissions, int[] results) {
        super.onRequestPermissionsResult(code, permissions, results);
        if (code != NETWORK_REQUEST) return;
        Runnable action = pendingNetwork;
        pendingNetwork = null;
        if (action != null) action.run();
    }

    private boolean pinging;

    void pingHost(JSONObject host) {
        if(pinging) return;
        if(host.optBoolean("vpnRequired")) {
            toast(text("This host requires a desktop VPN tunnel."));
            return;
        }
        String address=host.optString("address").trim();
        if(address.isEmpty()) return;
        allowNetwork(() -> {
            pinging=true;
            new Thread(() -> {
                String ip="";
                boolean reached=false;
                try {
                    java.net.InetAddress endpoint=java.net.InetAddress.getByName(address);
                    ip=endpoint.getHostAddress();
                    if(!endpoint.isAnyLocalAddress() && !endpoint.isMulticastAddress()) {
                        reached=endpoint.isReachable(2000);
                    }
                } catch(java.io.IOException | SecurityException ignored) {}
                String result=ip;
                boolean reply=reached;
                handler.post(() -> {
                    pinging=false;
                    if(!opened || locked || isDestroyed()) return;
                    JSONObject update=call("hostPing","id",host.optString("id"),"address",host.optString("address"),
                        "vault",host.optString("vault"),"ip",result);
                    if(!update.optBoolean("current")) return;
                    redrawHosts();
                    toast(text(reply ? "Host replied" : result.isEmpty() ? "Could not resolve host" : "No reply"));
                });
            }).start();
        });
    }

    void connect(JSONObject host) {
        new DesktopConnect(this,vault).connect(host);
    }

    void quickConnect(String text) {
        allowNetwork(() -> useTab(call("quickConnect","value",text)));
    }

    void openLog(JSONObject row) {
        JSONObject response = call("openLog","id",row.optString("id"));
        if (response.optBoolean("downloading")) { syncing = true; toast(text("Downloading log…")); }
        else useTab(response);
    }

    void openFiles(JSONObject host) { files.open(host); }

    MobileThemes themes() {
        if (themePicker==null) themePicker=new MobileThemes(this);
        return themePicker;
    }

    void applyTerminalSettings(JSONObject state) {
        if (state.has("error")) return;
        baseSize=state.optInt("font",14);
        lineHeight=state.optInt("lineHeight",138);
        if(!state.optBoolean("autocomplete") && suggestionStrip!=null) suggestions(null);
        applySize();
        rightClickPaste=state.optBoolean("rightClickPaste");
        bellSound=state.optBoolean("bellSound");
    }

    private void applySize() {
        terminal.font(zooms.getOrDefault(tabId,baseSize),lineHeight);
        secondaryTerminal.font(zooms.getOrDefault(secondaryId,baseSize),lineHeight);
    }

    void zoom(int delta) {
        if(delta==0) zooms.remove(tabId);
        else zooms.put(tabId,Math.max(4,Math.min(40,zooms.getOrDefault(tabId,baseSize)+delta)));
        applySize();
    }

    void terminalFullscreen() {
        terminalFull=!terminalFull;
        desktopFullscreen(terminalFull);
    }

    private void suggestions(JSONObject result) {
        suggestions.removeAllViews();
        JSONArray items=result==null ? null : result.optJSONArray("suggestions");
        if(items!=null) for(int i=0;i<items.length();i++) {
            String completion=items.optString(i);
            Button item=button(completion,() -> {
                call("panel","action","complete","id",tabId,"value",completion);
                suggestions(null);
                terminal.requestFocus();
            });
            item.setMaxWidth(dp(288));
            item.setSingleLine(true);
            suggestions.addView(item);
        }
        suggestionStrip.setVisibility(suggestions.getChildCount()==0?View.GONE:View.VISIBLE);
    }

    boolean pasteByMouse(String id) {
        if (!rightClickPaste || id.isEmpty()) return false;
        if (!id.equals(tabId)) focusPane(id);
        paste();
        return true;
    }

    void sftpSettings(LinearLayout card) { files.settings(card); }

    void localTerminal() { useTab(call("local")); }

    void tabAction(JSONObject tab,String action) {
        JSONObject result=call("tabAction","id",tab.optString("id"),"action",action);
        if(!result.optBoolean("credentials")) {
            useTab(result);
            return;
        }
        JSONObject data=call("hosts");
        JSONArray hosts=data.optJSONArray("hosts");
        for(int i=0;hosts!=null && i<hosts.length();i++) {
            JSONObject host=hosts.optJSONObject(i);
            if(host!=null && host.optString("id").equals(tab.optString("host"))) {
                new DesktopConnect(this,vault).show(host,host.optString("protocol"),"");
                return;
            }
        }
        toast(data.optString("error","Host not found."));
    }

    void useTab(JSONObject result) {
        if (result.has("error")) { toast(result.optString("error")); return; }
        dismissQuestion();
        terminal.clear();
        tabId = fieldValue(result,"selected");
        secondaryId = fieldValue(result,"secondary");
        broadcasting = result.optBoolean("broadcast");
        secondaryTerminal.clear();
        tabs = result.optJSONArray("tabs");
        suggestions(null);
        if(terminalFull) terminalFullscreen();
        bindDesktop();
        applySize();
        active = !tabId.isEmpty();
        setControl(false);
        terminalBarColor=TermianStyle.BAR;
        page(active ? "terminal" : "vault");
        updateTerminalTab();
        if(desktop==null) terminal.reportSize();
        if(!secondaryId.isEmpty()) secondaryTerminal.reportSize();
    }

    private void workspaceMenu() {
        java.util.ArrayList<String> choices=new java.util.ArrayList<>();
        choices.add("Split with a tab");
        if(!secondaryId.isEmpty()) {
            choices.add("Hide second pane");
            choices.add("Rotate split");
            choices.add(broadcasting ? "Stop broadcast" : "Broadcast to both panes");
        }
        choices.add("Save workspace");
        new AlertDialog.Builder(this).setTitle(text("Workspace")).setItems(choices.stream().map(MainActivity::text).toArray(String[]::new),(d,w) -> {
            String action=choices.get(w);
            if(action.equals("Hide second pane")) useTab(call("split","id",""));
            else if(action.equals("Rotate split")) {
                sideBySide=terminalSurface.getOrientation()!=LinearLayout.HORIZONTAL;
                arrangeTerminals();
            } else if(action.equals("Broadcast to both panes") || action.equals("Stop broadcast")) {
                useTab(call("broadcast","enabled",!broadcasting));
            } else if(action.equals("Save workspace")) {
                LinearLayout form=column();
                EditText name=field(form,text("Workspace name"),"",InputType.TYPE_CLASS_TEXT);
                new AlertDialog.Builder(this).setTitle(text("Save workspace")).setView(form)
                    .setNegativeButton(text("Cancel"),null).setPositiveButton(text("Save"),(x,y) ->
                        updateHosts(call("saveWorkspace","label",value(name)))).show();
            } else {
                java.util.ArrayList<JSONObject> targets=new java.util.ArrayList<>();
                java.util.ArrayList<String> names=new java.util.ArrayList<>();
                for(int i=0;i<tabs.length();i++) {
                    JSONObject t=tabs.optJSONObject(i);
                    if(!t.has("desktop") && !t.optString("id").equals(tabId)) { targets.add(t); names.add(t.optString("label")); }
                }
                if (names.isEmpty()) { toast(text("Open another terminal tab first.")); return; }
                new AlertDialog.Builder(this).setTitle(text("Second pane")).setItems(names.toArray(new String[0]),(x,y) ->
                    useTab(call("split","id",targets.get(y).optString("id")))).show();
            }
        }).show();
    }

    void openWorkspace(JSONObject row) { allowNetwork(() -> useTab(call("openWorkspace","id",row.optString("id")))); }
    void focusPane(String id) { if(!id.isEmpty())selectTab(id); }

    void selectTab(String id) { useTab(call("selectTab", "id", id)); }
    void closeTab(String id) {
        JSONObject result=call("disconnect","id",id);
        restoreButton.setVisibility(View.GONE);
        useTab(result);
        if(!result.has("restore")) {zooms.remove(id);return;}
        MobileVault owner=vault;
        restoreButton.setTag(id);
        restoreButton.setVisibility(View.VISIBLE);
        restoreButton.setOnClickListener(v -> {
            restoreButton.setVisibility(View.GONE);
            restoreButton.setTag(null);
            if(owner==vault) useTab(call("tabAction","id",id,"action","restore"));
        });
        handler.postDelayed(() -> {
            if(owner==vault && id.equals(restoreButton.getTag())) {
                call("tabAction","id",id,"action","expire");
                restoreButton.setVisibility(View.GONE);
                restoreButton.setTag(null);
                zooms.remove(id);
            }
        },3000);
    }

    void updateTerminalTab() {
        explorerButton.setVisibility(View.GONE);
        ready = false;
        for (int i = 0; i < tabs.length(); i++) {
            JSONObject tab = tabs.optJSONObject(i);
            if (tabId.equals(tab.optString("id"))) {
                ready = tab.optBoolean("ready");
                sessionName.setText(tab.optString("label"));
                explorerButton.setTag(tab.optString("label"));
                explorerButton.setVisibility(tab.optBoolean("ssh") ? View.VISIBLE : View.GONE);
                status.setText(tab.optString("status")+(broadcasting ? "  ·  "+text("Broadcast") : ""));
                break;
            }
        }
        if(page.equals("terminal")) updateSessionBar();
    }

    private void updateSessionBar() {
        terminalBar.setVisibility((!ready || broadcasting) && findBar.getVisibility()!=View.VISIBLE ? View.VISIBLE : View.GONE);
    }

    @Override public void onBackPressed() { back(); }

    private void back() {
        if (locked) {
            if (!opened) finish();
            return;
        }
        if(drawer!=null) { closeDrawer(); return; }
        if (opened && findBar.getVisibility()==View.VISIBLE) { closeFind(); return; }
        if (assistant!=null) { if(!assistant.back()) hideAssistant(); return; }
        if(outputPanel!=null) { showOutput(null);return; }
        if(opened && extraKeys.getVisibility()==View.VISIBLE) {toggleKeys();return;}
        if(terminalFull) {terminalFullscreen();return;}
        if (opened && desktop!=null && page.equals("terminal") && desktop.back()) return;
        if (opened && (page.equals("sftp") || filesDocked()) && files.back()) return;
        if (opened && page.equals("settings")) {
            if (settings.back()) renderSettings();
            else page(settingsReturn);
            return;
        }
        if (opened && page.equals("vault") && hostEditor!=null) confirmDiscard(this::closeHostEditor);
        else if (opened && !page.equals("vault")) page("vault");
        else if (opened && vault.back()) return;
        else finish();
    }

    private InputMethodManager ime() { return getSystemService(InputMethodManager.class); }

    void keyboard() {
        if (ready) {
            extraKeys.setVisibility(View.GONE);
            terminal.requestFocus();
            ime().showSoftInput(terminal, InputMethodManager.SHOW_IMPLICIT);
        }
    }

    private boolean terminalInput(String id) {
        return desktop==null && !locked && drawer == null && page.equals("terminal") && !id.isEmpty()
            && assistant==null && !findQuery.hasFocus()
            && (id.equals(tabId) || id.equals(secondaryId));
    }

    void typed(String id, String value) {
        if (!terminalInput(id) || value.isEmpty()) return;
        if (control && value.codePointCount(0, value.length()) == 1) key(id, value, value, false, false, false);
        else suggestions(call("text", "id", id, "value", value));
    }

    void key(String key, String typed, boolean ctrl, boolean alt, boolean shift) {
        key(tabId, key, typed, ctrl, alt, shift);
    }

    void key(String id, String key, String typed, boolean ctrl, boolean alt, boolean shift) {
        if (!terminalInput(id)) return;
        suggestions(call("key", "id", id, "value", key, "typed", typed, "ctrl", ctrl || control, "alt", alt, "shift", shift));
        if(control) setControl(false);
    }

    private void setControl(boolean enabled) {
        control=enabled;
        style.action(ctrlButton,enabled ? TermianStyle.GREEN : 0);
        ctrlButton.setTextColor(enabled ? TermianStyle.ON_ACCENT : TermianStyle.TEXT);
        ctrlButton.setSelected(enabled);
    }

    private void paste() {
        if (!ready || locked || !page.equals("terminal") || assistant!=null) return;
        ClipboardManager clipboard = getSystemService(ClipboardManager.class);
        ClipData clip = clipboard.getPrimaryClip();
        if (clip == null || clip.getItemCount() == 0) return;
        CharSequence text = clip.getItemAt(0).getText();
        if (text == null || text.length() > 262144) return;
        pasteText(text.toString());
    }

    void pasteText(String text) {
        if(!terminalInput(tabId) || !ready) return;
        String cleaned=text.replace("\r\n","\n").replace('\r','\n')
            .replaceAll("[\\p{Cc}&&[^\\n\\t]]","");
        if(cleaned.isEmpty()) return;
        if(!cleaned.contains("\n")) {
            suggestions(call("paste","value",cleaned));
            return;
        }
        String id=tabId, other=secondaryId;
        boolean both=broadcasting;
        MobileVault owner=vault;
        new AlertDialog.Builder(this).setTitle(text("Review paste. Newlines may run commands. Control codes were removed."))
            .setMessage(cleaned).setNegativeButton(text("Cancel"),null)
            .setPositiveButton(text("Paste"),(dialog,which) -> {
                if(opened && visible && ready && !locked && page.equals("terminal") && assistant==null &&
                    owner==vault && id.equals(tabId) && both==broadcasting && (!both || other.equals(secondaryId)))
                    suggestions(call("paste","value",cleaned));
            }).show();
    }

    private void resumePolling() {
        handler.removeCallbacks(poll);
        if (visible && opened && !locked) handler.post(poll);
    }

    private final Runnable poll = new Runnable() {
        @Override public void run() {
            if (!visible || !opened || locked) return;
            if (active || backgroundConnections || syncing || files.polling || vault.forwarding || offlineChat) {
                boolean viewing=desktop!=null && page.equals("terminal") && assistant==null && drawer==null;
                JSONObject info = call("poll","desktop",viewing);
                offlineChat=info.optBoolean("offlineChat");
                if(viewing) desktop.update(info.optJSONObject("desktop"));
                JSONArray now = info.optJSONArray("tabs");
                if (now != null && !tabs.toString().equals(now.toString())) {
                    tabs = now;
                    if (page.equals("terminal")) updateTerminalTab();
                    redrawNavigation();
                    drawerMenu();
                }
                JSONArray fileEvents = info.optJSONArray("files");
                if (fileEvents != null) files.events(fileEvents);
                JSONArray forwardEvents = info.optJSONArray("forwards");
                if (forwardEvents != null) vault.forwardEvents(forwardEvents);
                JSONObject frame = info.optJSONObject("frame");
                if (frame != null) {
                    terminal.frame(frame);
                    if (bellSound && page.equals("terminal") && frame.optBoolean("bell"))
                        terminal.playSoundEffect(android.view.SoundEffectConstants.CLICK);
                    int bg=TermianStyle.light ? TermianStyle.BAR : 0xff000000 | frame.optInt("bar",TermianStyle.BAR);
                    if(bg!=terminalBarColor) {
                        terminalBarColor=bg;
                        if(page.equals("terminal")) redrawNavigation();
                    }
                }
                JSONObject companion = info.optJSONObject("secondaryFrame");
                if (companion != null) {
                    secondaryTerminal.frame(companion);
                    if (bellSound && page.equals("terminal") && companion.optBoolean("bell"))
                        secondaryTerminal.playSoundEffect(android.view.SoundEffectConstants.CLICK);
                }
                JSONArray events = info.optJSONArray("events");
                if (events != null)
                    for (int i = 0; i < events.length(); i++) handle(events.optJSONObject(i), "answer", tabId);
                JSONObject preview = info.optJSONObject("preview");
                if (preview != null) {
                    syncing = false;
                    showCloudPreview(preview);
                }
                JSONObject log = info.optJSONObject("log");
                if (log != null) {
                    syncing = false;
                    useTab(log);
                }
                JSONObject sync = info.optJSONObject("sync");
                if (sync != null) {
                    syncing = false;
                    updateHosts(sync);
                    if (!sync.has("error")) toast(sync.optString("message"));
                }
            }
            if (assistant!=null) assistant.poll();
            handler.postDelayed(this, active ? 40 : 150);
        }
    };

    private void dismissQuestion() {
        if (question != null) { question.dismiss(); question = null; }
    }

    void handle(JSONObject event, String operation, String id) {
        switch (event.optString("type")) {
            case "status":
                ready = event.optBoolean("ready");
                updateSessionBar();
                status.setText(event.optString("value"));
                break;
            case "closed":
                ready = false;
                updateSessionBar();
                status.setText(event.optString("value"));
                if (question != null && !question.isShowing()) dismissQuestion();
                break;
            case "changed":
                dismissQuestion();
                question = new AlertDialog.Builder(this).setTitle(text("Ключ сервера изменился"))
                    .setMessage(fingerprint(event) + "\n" + text("Подключение отклонено."))
                    .setPositiveButton("OK", null).show();
                break;
            case "trust":
                dismissQuestion();
                question = new AlertDialog.Builder(this).setTitle(text("Проверьте ключ сервера"))
                    .setMessage(fingerprint(event))
                    .setNegativeButton(text("Отклонить"), (d,w) -> sendAnswer(operation, id, "trust", "reject"))
                    .setNeutralButton(text("Один раз"), (d,w) -> sendAnswer(operation, id, "trust", "once"))
                    .setPositiveButton(text("Запомнить"), (d,w) -> sendAnswer(operation, id, "trust", "save"))
                    .setOnCancelListener(d -> sendAnswer(operation, id, "trust", "reject")).show();
                break;
            case "prompt":
                dismissQuestion();
                LinearLayout form = column();
                EditText input = field(form, event.optString("value"), "", event.optBoolean("echo") ? InputType.TYPE_CLASS_TEXT : PASSWORD);
                question = new AlertDialog.Builder(this).setTitle(text("Вход по SSH"))
                    .setView(form)
                    .setNegativeButton(text("Отмена"), (d,w) -> sendAnswer(operation, id, "text", null))
                    .setPositiveButton(text("Продолжить"), (d,w) -> {
                        sendAnswer(operation, id, "text", value(input));
                        input.getText().clear();
                    })
                    .setOnCancelListener(d -> sendAnswer(operation, id, "text", null)).show();
                break;
            default: break;
        }
    }

    private String fingerprint(JSONObject event) {
        return event.optString("host") + " : " + event.optInt("port") + "\n" +
            event.optString("algorithm") + "  SHA256:" + event.optString("fingerprint");
    }

    private void sendAnswer(String operation, String id, String mode, String value) {
        call(operation, "id", id, "mode", mode, "value", value);
    }
    void toast(String message) { Toast.makeText(this, text(message), Toast.LENGTH_LONG).show(); }

    EditText field(LinearLayout form, String label, String initial, int type) {
        form.addView(fieldLabel(label));
        EditText input = new EditText(this);
        input.setTextSize(14);
        input.setContentDescription(label);
        input.setSingleLine((type & InputType.TYPE_TEXT_FLAG_MULTI_LINE) == 0);
        input.setInputType(type);
        input.setTypeface(style.medium);
        input.setText(initial);
        input.setSaveEnabled(false);
        input.setTextColor(TermianStyle.TEXT);
        input.setPadding(dp(14), dp(10), dp(14), dp(10));
        input.setMinimumHeight(dp(44));
        input.setBackground(style.shape(TermianStyle.INPUT,12));
        input.setOnFocusChangeListener((v,focused) -> {
            android.graphics.drawable.GradientDrawable bg=style.shape(TermianStyle.INPUT,12);
            if(focused) bg.setStroke(dp(1),TermianStyle.GREEN);
            v.setBackground(bg);
        });
        form.addView(input, new LinearLayout.LayoutParams(-1, -2));
        return input;
    }

    TextView fieldLabel(String label) {
        TextView title=style.text(label,12,TermianStyle.MUTED,500);
        title.setPadding(dp(2),dp(10),dp(2),dp(6));
        return title;
    }

    CheckBox check(LinearLayout form, String text) {
        CheckBox box = new CheckBox(this);
        box.setText(text);
        box.setTextColor(TermianStyle.TEXT);
        box.setTypeface(style.medium);
        box.setTextSize(13);
        box.setMinHeight(dp(44));
        form.addView(box);
        return box;
    }

    ScrollView scroll(LinearLayout form) {
        ScrollView scroll = new ScrollView(this);
        scroll.addView(form);
        return scroll;
    }

    static String value(EditText input) { return input.getText().toString(); }

    static String fieldValue(JSONObject record, String field) {
        return record.isNull(field) ? "" : record.optString(field);
    }

    private LinearLayout editorCard(LinearLayout form, String title) {
        LinearLayout card=column();
        card.setPadding(dp(12),dp(4),dp(12),dp(12));
        card.setBackground(style.shape(TermianStyle.SURFACE,14));
        TextView heading=style.text(title,15,TermianStyle.TEXT,800);
        heading.setPadding(0,dp(8),0,dp(4));
        card.addView(heading);
        LinearLayout.LayoutParams lp=new LinearLayout.LayoutParams(-1,-2);
        lp.bottomMargin=dp(12);
        form.addView(card,lp);
        return card;
    }

    private void closeHostEditor() {
        hostEditor=null;
        hostEdited=null;
        ime().hideSoftInputFromWindow(root.getWindowToken(),0);
        arrange();
    }

    private void confirmDiscard(Runnable done) {
        if(hostEdited==null || !hostEdited.getAsBoolean()) {
            done.run();
            return;
        }
        new AlertDialog.Builder(this).setTitle(text("Discard host changes?"))
            .setNegativeButton(text("Keep editing"),null).setPositiveButton(text("Discard"),(d,w) -> done.run()).show();
    }

    void edit(JSONObject host) {
        confirmDiscard(() -> showHostEditor(host));
    }

    private void showHostEditor(JSONObject host) {
        hostEditor=column();
        hostEditor.setBackgroundColor(TermianStyle.BG);
        LinearLayout pane=hostEditor;
        pane.setFocusableInTouchMode(true);
        LinearLayout header=new LinearLayout(this);
        header.setGravity(Gravity.CENTER_VERTICAL);
        header.setBackgroundColor(TermianStyle.SIDEBAR);
        android.widget.ImageView logo=style.icon(host==null ? "new_host" : style.hostIcon(host),0xffffffff);
        logo.setPadding(dp(9),dp(9),dp(9),dp(9));
        logo.setBackground(style.shape(host==null ? 0xff0c4a79 : style.tileColor(style.hostIcon(host)),13));
        LinearLayout.LayoutParams logoSlot=new LinearLayout.LayoutParams(dp(40),dp(40));
        logoSlot.leftMargin=dp(14);
        header.addView(logo,logoSlot);
        LinearLayout title=column();
        title.setPadding(dp(10),dp(8),0,dp(8));
        title.addView(style.text(host==null ? text("New Host") : text("Host Details"),17,TermianStyle.TEXT,700));
        title.addView(style.text(vaultName,13,MUTED,400));
        header.addView(title,new LinearLayout.LayoutParams(0,-2,1));
        String id=host==null ? "" : host.optString("id");
        if(host!=null) header.addView(style.iconAction("dots",text("Host actions"),() ->
            new AlertDialog.Builder(this).setTitle(host.optString("label")).setItems(new String[]{text("Delete host")},(d,w) ->
                new AlertDialog.Builder(this).setMessage(text("Delete this saved host?"))
                    .setNegativeButton(text("Cancel"),null).setPositiveButton(text("Delete"),(x,y) -> {
                        JSONObject result=call("deleteHost","id",id);
                        if(!result.has("error")) closeHostEditor();
                        updateHosts(result);
                    }).show()).show()));
        header.addView(style.iconAction("close",text("Close host editor"),() -> confirmDiscard(this::closeHostEditor)));
        pane.addView(header,new LinearLayout.LayoutParams(-1,dp(64)));

        LinearLayout form=column();
        form.setPadding(dp(14),dp(14),dp(14),0);
        LinearLayout addressCard=editorCard(form,text("Address"));
        String originalProtocol=host==null ? "SSH" : host.optString("protocol","SSH");
        String[] protocols={"SSH","RDP","VNC"};
        String[] ports={"22","3389","5900"};
        int originalType=Arrays.asList(protocols).indexOf(originalProtocol);
        android.widget.RadioGroup protocol=new android.widget.RadioGroup(this);
        protocol.setOrientation(LinearLayout.HORIZONTAL);
        addressCard.addView(protocol);
        for(int i=0;i<protocols.length;i++) {
            android.widget.RadioButton item=new android.widget.RadioButton(this);
            item.setId(View.generateViewId());
            item.setButtonDrawable(null);
            item.setGravity(Gravity.CENTER);
            item.setPadding(0,0,0,0);
            item.setText(protocols[i]);
            item.setTextSize(13);
            item.setTypeface(style.medium);
            item.setTextColor(TermianStyle.TEXT);
            item.setOnCheckedChangeListener((v,checked) -> style.action(v,checked ? TermianStyle.ACTIVE : TermianStyle.INPUT,12));
            style.action(item,TermianStyle.INPUT,12);
            android.widget.RadioGroup.LayoutParams lp=new android.widget.RadioGroup.LayoutParams(0,dp(44),1);
            if(i>0) lp.leftMargin=dp(4);
            protocol.addView(item,lp);
        }
        protocol.check(protocol.getChildAt(originalType).getId());
        java.util.function.IntSupplier typeIndex=() -> protocol.indexOfChild(protocol.findViewById(protocol.getCheckedRadioButtonId()));
        LinearLayout endpoint=new LinearLayout(this);
        addressCard.addView(endpoint);
        LinearLayout hostFields=column(),portFields=column();
        endpoint.addView(hostFields,new LinearLayout.LayoutParams(0,-2,1));
        LinearLayout.LayoutParams portSlot=new LinearLayout.LayoutParams(dp(86),-2);
        portSlot.leftMargin=dp(8);
        endpoint.addView(portFields,portSlot);
        EditText address=field(hostFields,text("IP or Hostname"),host==null ? "" : host.optString("address"),
            InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_URI);
        EditText port=field(portFields,text("Port"),host==null ? "22" : String.valueOf(host.optInt("port")),InputType.TYPE_CLASS_NUMBER);
        LinearLayout general=editorCard(form,text("General"));
        EditText name=field(general,text("Label"),host==null ? "" : host.optString("label"),InputType.TYPE_CLASS_TEXT);
        JSONObject data=call("vault");
        JSONObject vaultInfo=host==null ? new JSONObject() : call("vaultList");
        String sourceVault=vaultInfo.optString("selected");
        JSONArray entries=vaultInfo.optJSONArray("entries");
        android.widget.Spinner destination=entries==null || entries.length()==0 ? null
            : vault.pick(general,text("Vault"),entries,sourceVault,false);
        if(destination==null) general.addView(label(text("Vault")+": "+vaultName,14,MUTED));
        else destination.setEnabled(entries.length()>1);
        LinearLayout groupRow=column();
        general.addView(groupRow);
        android.widget.Spinner group=vault.pick(groupRow,text("Parent Group"),data.optJSONArray("groups"),host==null ? vault.groupId() : fieldValue(host,"groupId"));
        if(destination!=null) destination.setOnItemSelectedListener(new android.widget.AdapterView.OnItemSelectedListener() {
            @Override public void onItemSelected(android.widget.AdapterView<?> parent, View view, int position, long selected) {
                groupRow.setVisibility(MobileVault.choice(destination).equals(sourceVault) ? View.VISIBLE : View.GONE);
            }
            @Override public void onNothingSelected(android.widget.AdapterView<?> parent) {}
        });
        EditText tags=field(general,text("Tags (comma-separated)"),host==null ? "" : MobileVault.joinTags(host.optJSONArray("tags")),InputType.TYPE_CLASS_TEXT);
        LinearLayout metadata=editorCard(form,text("Host Details"));
        JSONObject card=host==null ? new JSONObject() : host;
        EditText environment=field(metadata,text("Environment"),card.optString("environment"),InputType.TYPE_CLASS_TEXT);
        int decimal=InputType.TYPE_CLASS_NUMBER|InputType.TYPE_NUMBER_FLAG_DECIMAL;
        LinearLayout hardware=new LinearLayout(this);
        metadata.addView(hardware);
        LinearLayout[] specs={column(),column(),column()};
        for(LinearLayout spec:specs) {
            LinearLayout.LayoutParams lp=new LinearLayout.LayoutParams(0,-2,1);
            if(spec!=specs[0]) lp.leftMargin=dp(6);
            hardware.addView(spec,lp);
        }
        EditText cpu=field(specs[0],text("CPU"),card.optString("cpu"),decimal);
        EditText ram=field(specs[1],text("RAM (GiB)"),card.optString("ram"),decimal);
        EditText disk=field(specs[2],text("Disk (GiB)"),card.optString("disk"),decimal);
        EditText country=field(metadata,text("Country"),card.optString("country"),InputType.TYPE_CLASS_TEXT);
        CheckBox hideFlag=check(metadata,text("Hide flag"));
        hideFlag.setChecked(card.optBoolean("hideFlag"));
        String[] icons={"","servers","linux","ubuntu","debian","terminal","code","brand","tunnel"};
        String[] iconTitles={text("Auto"),text("Servers"),"Linux","Ubuntu","Debian",text("Terminal"),text("Code"),"Termian",text("Tunnel")};
        android.widget.Spinner icon=vault.spinner(metadata,text("Icon"),iconTitles);
        int initialIcon=Math.max(0,Arrays.asList(icons).indexOf(card.optString("icon")));
        icon.setSelection(initialIcon);
        hostImage=null;
        imageButton=button(text("Choose image"),() -> {
            imageEditor=pane;
            startActivityForResult(new Intent(Intent.ACTION_OPEN_DOCUMENT).setType("image/*").addCategory(Intent.CATEGORY_OPENABLE),HOST_IMAGE);
        });
        metadata.addView(imageButton);
        if(!card.optString("image").isEmpty()) metadata.addView(button(text("Remove image"),() -> {
            hostImage="";
            imageButton.setText(text("Choose image"));
        }));
        LinearLayout credentials=editorCard(form,text("Credentials"));
        LinearLayout sshAccount=column(),rdpAccount=column(),vnc=column(),personal=column(),domainBox=column(),keyBox=column();
        credentials.addView(sshAccount);
        JSONArray hops=new JSONArray(), allHosts=data.optJSONArray("hosts");
        String initialHop=fieldValue(card,"gateway");
        for(int i=0;allHosts!=null && i<allHosts.length();i++) {
            JSONObject hop=allHosts.optJSONObject(i);
            if(!id.equals(hop.optString("id")) && hop.optBoolean("canJump")) hops.put(hop);
        }
        if(card.optBoolean("missing") || !initialHop.isEmpty() && !containsId(hops,initialHop)) {
            initialHop="missing";
            hops.put(obj("id",initialHop,"label",text("Choose a new jump host or clear the missing gateway.")));
        }
        android.widget.Spinner gateway=vault.pick(sshAccount,text("Jump Host"),hops,initialHop);
        CheckBox tmux=check(sshAccount,text("Resume via tmux"));
        tmux.setChecked(card.optBoolean("tmux"));
        CheckBox backspace=check(sshAccount,text("Backspace: Ctrl+H"));
        backspace.setChecked(card.optBoolean("backspace"));
        java.util.function.Supplier<String> details=() -> obj("cpu",value(cpu),"ram",value(ram),"disk",value(disk),
            "environment",value(environment),"country",value(country),"flag",hideFlag.isChecked(),"hop",MobileVault.choice(gateway),
            "icon",icon.getSelectedItemPosition(),"tmux",tmux.isChecked(),"backspace",backspace.isChecked()).toString();
        String originalDetails=details.get();
        credentials.addView(rdpAccount);
        credentials.addView(vnc);
        credentials.addView(personal);
        String linked=host==null ? "" : fieldValue(host,"identityId");
        JSONArray identities=data.optJSONArray("identities");
        android.widget.Spinner identity=vault.pick(sshAccount,text("Identity"),MobileVault.forProtocol(identities,"SSH"),linked);
        android.widget.Spinner rdpIdentity=vault.pick(rdpAccount,text("Identity"),MobileVault.forProtocol(identities,"RDP"),linked);
        String originalSize=host==null ? "" : fieldValue(host,"resolution");
        EditText resolution=field(rdpAccount,text("Resolution"),originalSize.equals("Auto") ? "" : originalSize,InputType.TYPE_CLASS_TEXT);
        resolution.setHint("1920x1080");
        CheckBox auto=check(rdpAccount,text("Auto"));
        auto.setChecked(originalSize.equals("Auto"));
        resolution.setEnabled(!auto.isChecked());
        auto.setOnCheckedChangeListener((b,on) -> resolution.setEnabled(!on));
        String[] modes={"Unencrypted","Tls","VeNCrypt"};
        android.widget.Spinner security=vault.spinner(vnc,text("Security"),new String[]{text("Unencrypted"),"TLS","VeNCrypt"});
        int originalMode=host==null ? 0 : Math.max(0,Arrays.asList(modes).indexOf(fieldValue(host,"transport")));
        security.setSelection(originalMode);
        EditText user=field(personal,text("Username"),host==null ? "" : fieldValue(host,"user"),InputType.TYPE_CLASS_TEXT);
        personal.addView(domainBox);
        EditText domain=field(domainBox,text("Domain"),host==null ? "" : fieldValue(host,"domain"),InputType.TYPE_CLASS_TEXT);
        String originalDomain=value(domain);
        EditText password=field(personal,text("Password"),"",PASSWORD);
        CheckBox clear=host==null ? null : check(personal,text("Remove saved password"));
        personal.addView(keyBox);
        android.widget.Spinner key=vault.pick(keyBox,text("SSH key"),data.optJSONArray("keys"),host==null ? "" : fieldValue(host,"keyId"));
        LinearLayout ssh=editorCard(form,"SSH");
        String originalStartup=host==null ? "" : fieldValue(host,"startupCommand");
        EditText startupCommand=field(ssh,text("Startup Command"),originalStartup,
            InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_MULTI_LINE | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
        startupCommand.setHint(text("No startup command"));
        startupCommand.setHintTextColor(MUTED);
        startupCommand.setMinLines(2);
        startupCommand.setMaxLines(6);
        startupCommand.setGravity(Gravity.TOP | Gravity.START);
        startupCommand.setTypeface(android.graphics.Typeface.MONOSPACE);
        JSONArray snippets=data.optJSONArray("snippets");
        boolean[] usedSnippet={false};
        if(snippets!=null && snippets.length()>0) {
            String[] labels=new String[snippets.length()];
            for(int i=0;i<labels.length;i++) labels[i]=snippets.optJSONObject(i).optString("display");
            ssh.addView(button(text("Use snippet"),() -> new AlertDialog.Builder(this).setTitle(text("Use snippet"))
                .setItems(labels,(dialog,position) -> {
                    if(hostEditor!=pane || locked) return;
                    usedSnippet[0]=true;
                    startupCommand.setText(snippets.optJSONObject(position).optString("script"));
                    startupCommand.requestFocus();
                    startupCommand.setSelection(startupCommand.length());
                }).setNegativeButton(text("Cancel"),null).show()));
        }
        java.util.function.BooleanSupplier startupChanged=() -> usedSnippet[0] || !value(startupCommand).equals(originalStartup);
        String originalTheme=host==null ? "" : fieldValue(host,"theme");
        LinearLayout appearance=editorCard(form,text("Terminal theme"));
        MobileThemes.Choice theme=themes().new Choice(originalTheme,call("terminalSettings").optString("theme"),nameValue -> true);
        appearance.addView(theme);
        java.util.function.Supplier<String> selectedIdentity=() -> typeIndex.getAsInt()==0 ? MobileVault.choice(identity)
            : typeIndex.getAsInt()==1 ? MobileVault.choice(rdpIdentity) : "";
        java.util.function.Supplier<String> size=() -> auto.isChecked() ? "Auto" : value(resolution);
        int[] lastType={originalType};
        Runnable refreshProtocol=() -> {
            int type=typeIndex.getAsInt();
            if(lastType[0]!=type) {
                if(value(port).equals(ports[lastType[0]])) port.setText(ports[type]);
                password.getText().clear();
                lastType[0]=type;
            }
            sshAccount.setVisibility(type==0 ? View.VISIBLE : View.GONE);
            rdpAccount.setVisibility(type==1 ? View.VISIBLE : View.GONE);
            vnc.setVisibility(type==2 ? View.VISIBLE : View.GONE);
            domainBox.setVisibility(type==1 ? View.VISIBLE : View.GONE);
            keyBox.setVisibility(type==0 ? View.VISIBLE : View.GONE);
            ssh.setVisibility(type==0 ? View.VISIBLE : View.GONE);
            appearance.setVisibility(type==0 ? View.VISIBLE : View.GONE);
            personal.setVisibility(selectedIdentity.get().isEmpty() ? View.VISIBLE : View.GONE);
        };
        android.widget.AdapterView.OnItemSelectedListener change=new android.widget.AdapterView.OnItemSelectedListener() {
            public void onItemSelected(android.widget.AdapterView<?> parent,View view,int position,long item) { refreshProtocol.run(); }
            public void onNothingSelected(android.widget.AdapterView<?> parent) {}
        };
        protocol.setOnCheckedChangeListener((g,checked) -> refreshProtocol.run());
        identity.setOnItemSelectedListener(change);
        rdpIdentity.setOnItemSelectedListener(change);
        refreshProtocol.run();
        String originalAddress=value(address), originalName=value(name), originalPort=value(port), originalTags=value(tags), originalUser=value(user);
        String originalGroup=MobileVault.choice(group), originalIdentity=selectedIdentity.get(), originalKey=MobileVault.choice(key);
        hostEdited=() -> hostImage!=null || !originalDetails.equals(details.get()) || !value(address).equals(originalAddress) || !value(name).equals(originalName) ||
            !value(port).equals(originalPort) || !value(tags).equals(originalTags) || !value(user).equals(originalUser) ||
            !MobileVault.choice(group).equals(originalGroup) || !selectedIdentity.get().equals(originalIdentity) ||
            typeIndex.getAsInt()!=originalType || security.getSelectedItemPosition()!=originalMode ||
            !value(domain).equals(originalDomain) || !size.get().equals(originalSize) ||
            !MobileVault.choice(key).equals(originalKey) || !theme.value().equals(originalTheme) || startupChanged.getAsBoolean() ||
            (destination!=null && !MobileVault.choice(destination).equals(sourceVault)) ||
            password.length()!=0 || clear!=null && clear.isChecked();
        pane.addView(scroll(form),new LinearLayout.LayoutParams(-1,0,1));

        LinearLayout footer=new LinearLayout(this);
        footer.setGravity(Gravity.END|Gravity.CENTER_VERTICAL);
        footer.setPadding(dp(10),dp(4),dp(10),dp(4));
        footer.setBackgroundColor(TermianStyle.SIDEBAR);
        Button cancel=button(text("Cancel"),() -> confirmDiscard(this::closeHostEditor));
        style.action(cancel,0);
        footer.addView(cancel);
        footer.addView(style.tool("check",text("Save"),TermianStyle.GREEN,() -> {
            if(value(address).trim().isEmpty()) {address.setError(text("Enter a host address"));address.requestFocus();return;}
            String target=destination==null ? sourceVault : MobileVault.choice(destination);
            boolean move=!target.equals(sourceVault);
            Runnable save=() -> {
                if(hostEditor!=pane || locked) return;
                JSONObject result=call("saveHost","id",id,"label",value(name),"address",value(address),
                    "port",value(port),"user",value(user),"password",value(password),
                    "cpu",value(cpu),"ram",value(ram),"disk",value(disk),"environment",value(environment),
                    "gateway",MobileVault.choice(gateway),"country",value(country),"hideFlag",hideFlag.isChecked(),
                    "icon",icon.getSelectedItemPosition()==initialIcon && hostImage==null ? null : icons[icon.getSelectedItemPosition()],
                    "image",hostImage,"tmux",tmux.isChecked(),"backspace",backspace.isChecked(),
                    "clearPassword",clear!=null && clear.isChecked(),"group",MobileVault.choice(group),
                    "protocol",protocols[typeIndex.getAsInt()],"domain",value(domain),"resolution",size.get(),
                    "transport",modes[security.getSelectedItemPosition()],
                    "identity",selectedIdentity.get(),"key",MobileVault.choice(key),"tags",value(tags),
                    "theme",theme.value().equals(originalTheme) ? null : theme.value(),
                    "startupCommand",startupChanged.getAsBoolean() ? value(startupCommand) : null,
                    "destinationVault",move ? target : null);
                if(!result.has("error")) { password.getText().clear(); closeHostEditor(); }
                updateHosts(result);
            };
            if(move) {
                String question=text("Move this host to {vault}?").replace("{vault}",destination.getSelectedItem().toString());
                new AlertDialog.Builder(this).setTitle(question)
                    .setMessage(text("The host moves to the top level of the destination Vault. Saved credentials and the startup command are copied if needed. Logs and host trust stay in the source Vault. Rules, snippet targets, and workspace panes in that Vault will no longer use this host."))
                    .setNegativeButton(text("Cancel"),null).setPositiveButton(text("Move host"),(d,w) -> save.run()).show();
            } else save.run();
        }));
        pane.addView(footer,new LinearLayout.LayoutParams(-1,dp(56)));
        if(!page.equals("vault")) page("vault"); else arrange();
        pane.requestFocus();
    }

    void cloudMenu() {
        if (syncing) { toast(text("Cloud operation in progress.")); return; }
        JSONObject config = call("cloud");
        if (config.optBoolean("disabled")) {
            settingsReturn=page;
            settings.openAccount();
            page("settings");
            return;
        }
        if (!config.optBoolean("configured")) { cloudSettings(config); return; }
        new AlertDialog.Builder(this).setTitle(text("Self-hosted cloud")).setItems(new String[]{text("Check changes"), text("Settings")}, (d,w) -> {
            if (w == 1) cloudSettings(config);
            else allowNetwork(() -> cloudOperation("cloudPreview"));
        }).show();
    }

    void editCloudSettings() {
        if (syncing) toast(text("Cloud operation in progress."));
        else cloudSettings(call("cloud"));
    }

    void cloudAction(String operation) {
        if (syncing) { toast(text("Cloud operation in progress.")); return; }
        allowNetwork(() -> {
            previewAction=operation.startsWith("force") ? operation : "";
            cloudOperation(previewAction.isEmpty() ? operation : "cloudPreview");
        });
    }

    private void cloudOperation(String operation) {
        if (syncing) { toast(text("Cloud operation in progress.")); return; }
        JSONObject result = call(operation);
        if (result.has("error")) {
            if (operation.equals("cloudPreview")) previewAction="";
            toast(text(result.optString("error")));
        }
        else { syncing = true; toast(operation.equals("cloudPreview") ? text("Checking changes…") : text("Sync in progress…")); }
    }

    private void showCloudPreview(JSONObject result) {
        String requested=previewAction;
        previewAction="";
        if (result.has("error")) {
            new AlertDialog.Builder(this).setTitle(text("Sync")).setMessage(result.optString("error"))
                .setNegativeButton(text("Close"),null).setPositiveButton(text("Check again"),(d,w) -> cloudOperation("cloudPreview")).show();
            return;
        }
        StringBuilder summary = new StringBuilder(result.optString("message"));
        JSONArray changes = result.optJSONArray("changes");
        if (changes != null) for (int i = 0; i < changes.length(); i++) summary.append("\n").append(changes.optString(i));
        if (!requested.isEmpty() && result.optBoolean(requested.equals("forceUpload") ? "canUpload" : "canDownload")) {
            confirmCloudReplacement(requested,summary.toString());
            return;
        }
        java.util.ArrayList<String> labels = new java.util.ArrayList<>();
        labels.add(text("Sync")); labels.add(text("Check again"));
        if (result.optBoolean("canUpload")) labels.add(text("Force upload"));
        if (result.optBoolean("canDownload")) labels.add(text("Force download"));
        new AlertDialog.Builder(this).setTitle(text("Sync preview")).setMessage(summary.toString())
            .setNegativeButton(text("Close"),null).setPositiveButton(text("Sync"),(d,w) -> cloudOperation("sync"))
            .setNeutralButton(text("More"),(d,w) -> new AlertDialog.Builder(this).setTitle(text("Cloud actions"))
                .setItems(labels.toArray(new String[0]),(x,y) -> {
                    String action = labels.get(y);
                    if (y < 2) cloudOperation(y == 0 ? "sync" : "cloudPreview");
                    else confirmCloudReplacement(action.equals(text("Force upload")) ? "forceUpload" : "forceDownload", "");
                }).show()).show();
    }

    private void confirmCloudReplacement(String operation, String summary) {
        boolean upload=operation.equals("forceUpload");
        String warning=text(upload ? "Replace the cloud snapshot with this device's Vault?"
            : "Back up this device's Vault and replace its synced records with the cloud snapshot?");
        new AlertDialog.Builder(this).setTitle(text(upload ? "Force upload" : "Force download"))
            .setMessage(summary.isEmpty() ? warning : summary + "\n\n" + warning)
            .setNegativeButton(text("Cancel"),null).setPositiveButton(text("Confirm"),(d,w) -> cloudOperation(operation)).show();
    }

    private void cloudSettings(JSONObject config) {
        LinearLayout form = column();
        EditText url = field(form, text("HTTPS-адрес сервера"), fieldValue(config, "url"), InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_URI);
        EditText token = field(form, text("Токен"), "", PASSWORD);
        EditText secret = field(form, text("Пароль снимка"), "", PASSWORD);
        CheckBox empty = check(form, text("Использовать пустой пароль снимка"));
        EditText user = field(form, text("Логин Basic auth"), fieldValue(config, "basicUser"), InputType.TYPE_CLASS_TEXT);
        EditText password = field(form, text("Пароль Basic auth"), "", PASSWORD);
        if (!config.isNull("url")) form.addView(label(text("Пустые поля секретов сохраняют прежние значения для этого сервера."), 14, MUTED));
        AlertDialog dialog = new AlertDialog.Builder(this).setTitle(text("Своё облако")).setView(scroll(form))
            .setNegativeButton(text("Отмена"), null).setPositiveButton(text("Сохранить"), null).show();
        dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(v -> {
            JSONObject result = call("configureCloud", "url", value(url), "token", value(token), "passphrase", value(secret),
                "emptyPassphrase", empty.isChecked(), "basicUser", value(user), "basicPassword", value(password));
            if (result.has("error")) toast(text(result.optString("error")));
            else {
                token.getText().clear();
                secret.getText().clear();
                password.getText().clear();
                dialog.dismiss();
                renderSettings();
            }
        });
    }
    private static boolean containsId(JSONArray items,String id) {
        for(int i=0;i<items.length();i++) if(items.optJSONObject(i).optString("id").equals(id)) return true;
        return false;
    }

    void importSsh() {
        startActivityForResult(new Intent(Intent.ACTION_OPEN_DOCUMENT).setType("*/*").addCategory(Intent.CATEGORY_OPENABLE),IMPORT_SSH);
    }

    void importRdp() {
        startActivityForResult(new Intent(Intent.ACTION_OPEN_DOCUMENT).setType("*/*").addCategory(Intent.CATEGORY_OPENABLE),IMPORT_RDP);
    }

    void exportRdp(String data) {
        rdpExport=data;
        startActivityForResult(new Intent(Intent.ACTION_CREATE_DOCUMENT).setType("application/x-rdp")
            .addCategory(Intent.CATEGORY_OPENABLE).putExtra(Intent.EXTRA_TITLE,"Termian.rdp"),EXPORT_RDP);
    }

    private void readDocument(int request,android.net.Uri uri) {
        MobileVault target=vault;
        LinearLayout editor=imageEditor;
        new Thread(() -> {
            try(java.io.InputStream in=getContentResolver().openInputStream(uri);
                java.io.ByteArrayOutputStream data=new java.io.ByteArrayOutputStream()) {
                if(request==IMPORT_SSH || request==IMPORT_RDP) {
                    byte[] buf=new byte[16384];
                    int n;
                    while((n=in.read(buf))!=-1) {
                        if(data.size()+n>(request==IMPORT_RDP ? 262144 : 1048576)) throw new java.io.IOException();
                        data.write(buf,0,n);
                    }
                    if(request==IMPORT_RDP) {
                        String encoded=android.util.Base64.encodeToString(data.toByteArray(),android.util.Base64.NO_WRAP);
                        runOnUiThread(() -> {
                            if(locked || target!=vault || isDestroyed()) return;
                            JSONObject profile=call("importRdp","data",encoded);
                            if(profile.has("error")) toast(profile.optString("error"));
                            else new DesktopConnect(this,vault).show(null,"RDP",profile.optString("address"),profile);
                        });
                        return;
                    }
                    String config=java.nio.charset.StandardCharsets.UTF_8.newDecoder().decode(java.nio.ByteBuffer.wrap(data.toByteArray())).toString();
                    runOnUiThread(() -> {
                        if(!locked && target==vault) updateHosts(call("importSsh","config",config,"group",vault.groupId()));
                    });
                } else {
                    android.graphics.BitmapFactory.Options options=new android.graphics.BitmapFactory.Options();
                    options.inJustDecodeBounds=true;
                    android.graphics.BitmapFactory.decodeStream(in,null,options);
                    if(options.outWidth<=0 || options.outHeight<=0) throw new java.io.IOException();
                    options.inJustDecodeBounds=false;
                    options.inSampleSize=1;
                    while(Math.max(options.outWidth,options.outHeight)/options.inSampleSize>192) options.inSampleSize*=2;
                    try(java.io.InputStream source=getContentResolver().openInputStream(uri)) {
                        android.graphics.Bitmap bitmap=android.graphics.BitmapFactory.decodeStream(source,null,options);
                        if(bitmap==null || !bitmap.compress(android.graphics.Bitmap.CompressFormat.PNG,100,data)) throw new java.io.IOException();
                        String encoded=android.util.Base64.encodeToString(data.toByteArray(),android.util.Base64.NO_WRAP);
                        runOnUiThread(() -> {
                            if(!locked && editor==hostEditor && editor!=null) {
                                hostImage=encoded;
                                imageButton.setText(text("Change image"));
                            }
                        });
                    }
                }
            } catch(Exception e) { runOnUiThread(() -> toast("Could not read the selected item.")); }
        }).start();
    }

    @Override protected void onActivityResult(int request, int result, Intent data) {
        super.onActivityResult(request,result,data);
        if(look.result(request,result,data)) return;
        if(request==MobileAssistant.PICK_FILES) {
            if(assistant!=null) assistant.pickedFiles(result,data);
            return;
        }
        if(request==EXPORT_RDP) {
            String content=rdpExport;
            rdpExport=null;
            if(result==RESULT_OK && data!=null && data.getData()!=null && !locked && content!=null) {
                new Thread(() -> {
                    try(java.io.OutputStream out=getContentResolver().openOutputStream(data.getData(),"wt")) {
                        if(out==null) throw new java.io.IOException();
                        out.write(content.getBytes(java.nio.charset.StandardCharsets.UTF_8));
                    } catch(Exception e) { runOnUiThread(() -> toast("Could not save the selected file.")); }
                }).start();
            }
            return;
        }
        if(request==IMPORT_SSH || request==IMPORT_RDP || request==HOST_IMAGE) {
            if(result==RESULT_OK && data!=null && data.getData()!=null) readDocument(request,data.getData());
            imageEditor=null;
            return;
        }
        if(desktop!=null && desktop.result(request,result,data)) return;
        if (!deviceAuth.result(request,result) && files != null) files.result(request,result,data);
    }

    void runSnippet(JSONObject snippet) {
        JSONObject result = call("snippetRun", "id", snippet.optString("id"));
        if (result.has("error")) toast(result.optString("error"));
        else page("terminal");
    }

    void refreshVault() {
        redrawHosts();
        if(page.equals("vault")) redrawNavigation();
    }

    void openSettings() {
        if (page.equals("settings")) return;
        settingsReturn=page;
        settings.open();
        page("settings");
    }

    void renderSettings() {
        if (!page.equals("settings")) return;
        redrawNavigation();
        arrange();
    }

    int appearanceMode() {
        return Math.max(0,Math.min(2,getPreferences(MODE_PRIVATE).getInt("ui:theme",0)));
    }

    void appearance(int mode,boolean compact) {
        getPreferences(MODE_PRIVATE).edit().putInt("ui:theme",mode).putBoolean("ui:compact",compact).apply();
        refreshColors();
    }

    void refreshWallpaper() {
        root.invalidate();
        if(terminal!=null) terminal.invalidate();
        if(secondaryTerminal!=null) secondaryTerminal.invalidate();
    }

    void refreshColors() {
        applyAppearance(getResources().getConfiguration());
        renderSettings();
    }

    private void applyAppearance(Configuration config) {
        int mode=appearanceMode();
        boolean light=mode==1 || mode==2 && (config.uiMode & Configuration.UI_MODE_NIGHT_MASK)==Configuration.UI_MODE_NIGHT_NO;
        boolean changed=TermianStyle.configure(light,getPreferences(MODE_PRIVATE).getBoolean("ui:compact",false),look);
        if(!changed && root!=null) return;
        BACKGROUND=TermianStyle.BG;
        ACCENT=TermianStyle.GREEN_TEXT;
        MUTED=TermianStyle.MUTED;
        terminalBarColor=TermianStyle.BAR;
        setTheme(getResources().getIdentifier(light ? "TermianLight" : "Termian","style",getPackageName()));
        getWindow().getDecorView().setSystemUiVisibility(light ?
            View.SYSTEM_UI_FLAG_LIGHT_STATUS_BAR | View.SYSTEM_UI_FLAG_LIGHT_NAVIGATION_BAR : 0);
        getWindow().setStatusBarColor(TermianStyle.BAR);
        getWindow().setNavigationBarColor(TermianStyle.BAR);
        if(root!=null) {
            TermianStyle.refresh(appFrame);
            if(console!=null && console.getParent()==null) TermianStyle.refresh(console);
            if(files!=null && files.view.getParent()==null) TermianStyle.refresh(files.view);
            for(MobileFiles saved:backgroundFiles.values()) TermianStyle.refresh(saved.view);
        }
    }


    String languageTag() {
        android.content.SharedPreferences prefs = getPreferences(MODE_PRIVATE);
        return prefs.getString("ui:language", prefs.getBoolean("ui:russian", false) ? "ru" : "en");
    }

    void setLanguage(String tag) {
        if (languageTag().equals(tag)) return;
        getPreferences(MODE_PRIVATE).edit().putString("ui:language", tag).apply();
        applyLanguage(tag);
        vaultName=call("vaultList").optString("vaultName",vaultName);
        drawerButton.setContentDescription(text("Open navigation menu"));
        newTabButton.setContentDescription(text("New Tab"));
        settingsBack.setContentDescription(text("Back"));
        renderSettings();
    }

    private void quit() {
        if (files.documentOperation()) { toast(text("Finish the current file operation first.")); return; }
        if (syncing) { toast(text("Cloud operation in progress.")); return; }
        confirmDiscard(() -> new AlertDialog.Builder(this).setTitle(text("Quit Termian"))
            .setMessage(text("Close all sessions and quit Termian?"))
            .setNegativeButton(text("Cancel"),null).setPositiveButton(text("Quit Termian"),(d,w) -> finishAndRemoveTask()).show());
    }

    @Override public boolean dispatchKeyEvent(android.view.KeyEvent event) {
        View focus = getCurrentFocus();
        if(opened && !locked && page.equals("vault") && hostEditor==null && drawer==null && !(focus instanceof EditText)
            && event.isCtrlPressed() && event.getKeyCode()==android.view.KeyEvent.KEYCODE_Z) {
            if(event.getAction()==android.view.KeyEvent.ACTION_DOWN && event.getRepeatCount()==0) updateHosts(call("undo"));
            return true;
        }
        if(focus instanceof TerminalView && event.getAction()==android.view.KeyEvent.ACTION_DOWN && !locked && event.isCtrlPressed()) {
            switch(event.getKeyCode()) {
                case android.view.KeyEvent.KEYCODE_EQUALS: case android.view.KeyEvent.KEYCODE_PLUS: zoom(1);return true;
                case android.view.KeyEvent.KEYCODE_MINUS: zoom(-1);return true;
                case android.view.KeyEvent.KEYCODE_0: zoom(0);return true;
            }
        }
        if (focus instanceof TerminalView && !(event.isCtrlPressed() && event.isShiftPressed()))
            return super.dispatchKeyEvent(event);
        if (opened && settings!=null && !locked && drawer==null && !page.equals("settings")
            && !(focus instanceof EditText) && event.getAction()==android.view.KeyEvent.ACTION_DOWN) {
            String action=settings.shortcut(event);
            if (!action.isEmpty() && runShortcut(action,event.getRepeatCount()==0)) return true;
        }
        return super.dispatchKeyEvent(event);
    }

    private boolean runShortcut(String action, boolean run) {
        boolean current=desktop==null && page.equals("terminal") && !tabId.isEmpty() && assistant==null;
        switch (action) {
            case "copyFromTerminal": if (!current) return false; if (run) copySelection(tabId); return true;
            case "selectAllInTerminal":
                if (!current) return false;
                if (run) call("terminalSelection","id",tabId,"action","all");
                return true;
            case "openTerminalSearch": if (!current) return false; if (run) openFind(); return true;
            case "pasteToTerminal": if (!current) return false; if (run) paste(); return true;
            case "localTerminal": if (run) localTerminal(); return true;
            case "close": if (!current) return false; if (run) closeTab(tabId); return true;
            case "bottom": case "top":
                if (tabs.length()==0) return false;
                if (run) cycleTerminal(action.equals("bottom") ? 1 : -1);
                return true;
            case "forwarding": if (run) vault.openSection("Port Forwarding"); return true;
            case "newTab": if (run) newLauncher(); return true;
            case "toggleSplitViewBroadcastMode":
                if (!current || secondaryId.isEmpty()) return false;
                if (run) useTab(call("broadcast","enabled",!broadcasting));
                return true;
            case "snippets": if (run) vault.openSection("Snippets"); return true;
            default: return false;
        }
    }

    private void cycleTerminal(int step) {
        int current=-1;
        for (int i=0;i<tabs.length();i++) if (tabId.equals(tabs.optJSONObject(i).optString("id"))) current=i;
        int index=current<0 ? (step>0 ? 0 : tabs.length()-1) : (current+step+tabs.length())%tabs.length();
        selectTab(tabs.optJSONObject(index).optString("id"));
    }

    boolean privacyLocked() { return locked; }

    void lock() {
        if (!opened || locked) return;
        hideAssistant();
        closeFind();
        if(desktop!=null) desktop.leave();
        locked = true;
        handler.removeCallbacks(poll);
        updates.detach();
        dismissQuestion();
        closeDrawer();
        ime().hideSoftInputFromWindow(root.getWindowToken(), 0);
        showPrivacy();
    }

    private void showPrivacy() {
        root.setVisibility(View.GONE);
        privacy = new ScrollView(this);
        privacy.setBackgroundColor(BACKGROUND);
        privacy.setFillViewport(true);
        LinearLayout panel = column();
        panel.setGravity(Gravity.CENTER);
        panel.setPadding(dp(16),dp(16),dp(16),dp(16));
        panel.addView(style.icon("privacy_lock", ACCENT), new LinearLayout.LayoutParams(dp(42), dp(42)));
        TextView title = label(text("Termian is locked"), 24, TermianStyle.TEXT);
        title.setGravity(Gravity.CENTER);
        panel.addView(title);
        privacyHint = label("", 16, MUTED);
        privacyHint.setGravity(Gravity.CENTER);
        panel.addView(privacyHint);
        privacyAction = button(text("Unlock"), this::requestAuthentication);
        style.action(privacyAction, TermianStyle.ACTIVE);
        privacyAction.setMinWidth(dp(160));
        panel.addView(privacyAction, new LinearLayout.LayoutParams(-2, -2));
        privacy.addView(panel, new ScrollView.LayoutParams(-1, -2));
        appFrame.addView(privacy, new FrameLayout.LayoutParams(-1, -1));
        refreshPrivacy();
    }

    private void refreshPrivacy() {
        boolean secure = deviceAuth.secure();
        privacyHint.setText(text(secure ? "Confirm with Android to continue." : "Set up a screen lock in Android to open Termian."));
        privacyAction.setText(text(secure ? "Unlock" : "Open Android security settings"));
    }

    private void requestAuthentication() {
        if (deviceAuth.secure()) {
            promptOnStart = false;
            deviceAuth.request();
        } else {
            try {
                startActivity(new Intent(Settings.ACTION_SECURITY_SETTINGS));
            } catch (ActivityNotFoundException | SecurityException e) {
                toast(text("Android could not open the security settings."));
            }
        }
    }

    void authenticationUnavailable() {
        if (!locked || isFinishing() || isDestroyed()) return;
        refreshPrivacy();
        toast(text("Authentication did not complete."));
    }

    void deviceAuthenticated() {
        if (!locked || isFinishing() || isDestroyed()) return;
        if (!deviceAuth.secure()) {
            authenticationUnavailable();
            return;
        }
        locked = false;
        appFrame.removeView(privacy);
        privacy = null;
        privacyHint = null;
        privacyAction = null;
        root.setVisibility(View.VISIBLE);
        if (!opened) {
            openVault();
            if (visible && updates != null) updates.start();
        } else {
            redrawHosts();
            renderSettings();
        }
        resumePolling();
    }

}
