package app.termian.mobile;

import static app.termian.mobile.MainActivity.text;

import android.app.AlertDialog;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.text.Editable;
import android.text.InputType;
import android.text.TextWatcher;
import android.view.View;
import android.widget.ArrayAdapter;
import android.widget.Button;
import android.widget.CheckBox;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.Spinner;
import android.widget.TextView;
import java.util.ArrayList;
import java.util.Locale;
import org.json.JSONArray;
import org.json.JSONObject;

final class MobileVault {
    private static final String[] SECTIONS = {"Hosts","Keychain","Port Forwarding","Snippets","Known Hosts","Logs"};
    private static final String[] ICONS = {"hosts","keychain","port_forwarding","snippets","known_hosts","logs"};
    private final MainActivity app;
    private String section = "Hosts", group = "", filter = "";
    private JSONObject data;
    private final java.util.Map<String,String> parents=new java.util.HashMap<>();
    private final java.util.Map<String,Integer> counts=new java.util.HashMap<>();
    private final java.util.Set<String> collapsed=new java.util.HashSet<>();
    private final java.util.Set<String> nested=new java.util.HashSet<>();
    private View breadcrumbs;
    private TextView serverCount, collapseButton;
    private LinearLayout rows;
    private ScrollView cardScroll;
    private LinearLayout gridRow;
    private boolean grid=true, favorites, connected;
    private int columns=1, used=0, sort=0;
    boolean forwarding;

    MobileVault(MainActivity app) { this.app = app; }

    private static JSONArray list(JSONObject data, String name) {
        JSONArray values = data.optJSONArray(name);
        return values == null ? new JSONArray() : values;
    }

    private JSONArray list(String name) { return list(data, name); }

    static String joinTags(JSONArray values) {
        ArrayList<String> tags = new ArrayList<>();
        if (values != null) for (int i=0; i<values.length();i++) tags.add(values.optString(i));
        return String.join(", ", tags);
    }

    private static String value(JSONObject row,String key) {
        return row == null ? "" : MainActivity.fieldValue(row,key);
    }

    String groupId() { return group; }

    private void refresh() { app.refreshVault(); }

    boolean back() {
        if(!section.equals("Hosts") || group.isEmpty()) return false;
        group=value(find("groups",group),"parent");
        refresh();
        return true;
    }

    void launcher(LinearLayout container) {
        cardScroll=null;
        data=app.call("vault");
        ScrollView scroll=new ScrollView(app);
        scroll.setFillViewport(true);
        android.widget.FrameLayout center=new android.widget.FrameLayout(app);
        scroll.addView(center);
        LinearLayout content=app.column();
        content.setPadding(app.dp(10),app.dp(10),app.dp(10),app.dp(10));
        center.addView(content,new android.widget.FrameLayout.LayoutParams(-1,-2,android.view.Gravity.TOP|android.view.Gravity.CENTER_HORIZONTAL));
        center.addOnLayoutChangeListener((v,left,top,right,bottom,oldLeft,oldTop,oldRight,oldBottom) -> {
            int width=Math.min(right-left,app.dp(752));
            if(content.getLayoutParams().width!=width) {
                android.view.ViewGroup.LayoutParams lp=content.getLayoutParams();
                lp.width=width;
                content.setLayoutParams(lp);
            }
        });
        EditText quick=searchField(text("Search hosts or tabs"),true);
        quick.setImeOptions(android.view.inputmethod.EditorInfo.IME_ACTION_GO);
        content.addView(quick,new LinearLayout.LayoutParams(-1,app.dp(48)));
        LinearLayout actions=new LinearLayout(app);
        actions.setPadding(0,app.dp(8),0,app.dp(8));
        content.addView(actions);
        LinearLayout connection=new LinearLayout(app);
        content.addView(connection);
        LinearLayout.LayoutParams left=new LinearLayout.LayoutParams(0,app.dp(48),1);
        left.rightMargin=app.dp(8);
        actions.addView(app.style.tool("terminal",text("Terminal"),TermianStyle.SURFACE,app::localTerminal),left);
        actions.addView(app.style.tool("sftp","SFTP",TermianStyle.SURFACE,() -> app.page("sftp")),
            new LinearLayout.LayoutParams(0,app.dp(48),1));
        LinearLayout quickConnect=app.style.tool("connect",text("Quick Connect"),TermianStyle.ACTIVE,
            () -> new DesktopConnect(app,this).quick(MainActivity.value(quick).trim()));
        LinearLayout diagnostics=app.style.tool("servers",text("Network Diagnostics"),TermianStyle.SURFACE,
            () -> diagnostics(MainActivity.value(quick).trim()));
        ((TextView)quickConnect.getChildAt(1)).setMaxLines(2);
        ((TextView)diagnostics.getChildAt(1)).setMaxLines(2);
        connection.addView(quickConnect,left);
        connection.addView(diagnostics,new LinearLayout.LayoutParams(0,app.dp(48),1));
        connection.setPadding(0,0,0,app.dp(10));
        LinearLayout results=app.column();
        content.addView(results);
        Runnable update=() -> {
            String query=MainActivity.value(quick).trim();
            results.removeAllViews();
            if(query.isEmpty()) {
                if(list("workspaces").length()>0) {
                    LinearLayout block=launcherBlock(results,text("Workspace templates"));
                    for(int i=0;i<list("workspaces").length();i++) {
                        JSONObject item=list("workspaces").optJSONObject(i);
                        add(block,app.style.card("workspace",TermianStyle.TILE,item.optString("label"),item.optInt("count")+" terminals",
                            () -> app.openWorkspace(item),() -> new AlertDialog.Builder(app).setTitle(text("Delete workspace template?"))
                                .setNegativeButton(text("Cancel"),null).setPositiveButton(text("Delete"),(d,w) ->
                                    app.updateHosts(app.call("deleteWorkspace","id",item.optString("id")))).show()));
                    }
                }
                JSONArray recent=list("recent");
                LinearLayout block=launcherBlock(results,recent.length()==0 ? text("Recent sessions") : text("Recent connections"));
                for(int i=0;i<recent.length();i++) {
                    JSONObject host=find("hosts",value(recent.optJSONObject(i),"id"));
                    if (host!=null) add(block,hostCard(host,false));
                }
                if(recent.length()==0) block.addView(app.label(text("Recent connections appear here after you open a terminal."),14,TermianStyle.MUTED));
                return;
            }
            LinearLayout block=launcherBlock(results,text("Search results"));
            for(JSONObject host:matchingHosts(query)) add(block,hostCard(host,false));
            JSONArray tabs=app.terminalTabs();
            for(int i=0;i<tabs.length();i++) {
                JSONObject tab=tabs.optJSONObject(i);
                if(tab!=null && contains(tab.optString("label"),query))
                    add(block,app.style.connection(tab,"terminal",tab.optString("label"),text("Open terminal"),
                        () -> app.selectTab(tab.optString("id")),null,false));
            }
            add(block,app.style.card("connect",TermianStyle.TILE,text("Quick Connect"),query,() -> app.quickConnect(query),null));
        };
        quick.setOnEditorActionListener((v,id,event) -> {openLauncherQuery(MainActivity.value(quick));return true;});
        watch(quick,update);
        update.run();
        container.addView(scroll,new LinearLayout.LayoutParams(-1,0,1));
    }

    private void diagnostics(String host) {
        LinearLayout form=app.column();
        EditText address=app.field(form,text("Address"),host,InputType.TYPE_CLASS_TEXT|InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
        Spinner mode=spinner(form,text("Check"),new String[]{"DNS",text("Ping"),"TCP"});
        EditText port=app.field(form,text("TCP port"),"22",InputType.TYPE_CLASS_NUMBER);
        TextView output=app.label("",14,TermianStyle.TEXT);
        output.setTextIsSelectable(true);
        form.addView(output);
        AlertDialog dialog=new AlertDialog.Builder(app).setTitle(text("Network Diagnostics")).setView(app.scroll(form))
            .setNegativeButton(text("Close"),null).setPositiveButton(text("Check"),null).show();
        Button run=dialog.getButton(AlertDialog.BUTTON_POSITIVE);
        run.setOnClickListener(v -> {
            String name=MainActivity.value(address).trim();
            int type=mode.getSelectedItemPosition();
            if(name.isEmpty()) {address.setError(text("Enter a host address"));return;}
            int number;
            try {number=Integer.parseInt(MainActivity.value(port));} catch(NumberFormatException e) {number=0;}
            if(type==2 && (number<1 || number>65535)) {port.setError(text("Ports must be between 1 and 65535."));return;}
            final int destination=number;
            app.allowNetwork(() -> {
                if(!dialog.isShowing() || app.privacyLocked()) return;
                output.setText(text("Loading…"));
                run.setEnabled(false);
                new Thread(() -> {
                    String result;
                    try {
                        java.net.InetAddress[] addresses=java.net.InetAddress.getAllByName(name);
                        java.net.InetAddress endpoint=addresses[0];
                        if(type==0) {
                            StringBuilder found=new StringBuilder();
                            for(java.net.InetAddress a:addresses) found.append(a.getHostAddress()).append("\n");
                            result=found.toString().trim();
                        } else if(endpoint.isAnyLocalAddress() || endpoint.isMulticastAddress()) {
                            result=text("Select a unicast address.");
                        } else {
                            long start=android.os.SystemClock.elapsedRealtime();
                            boolean ok;
                            if(type==1) ok=endpoint.isReachable(2000);
                            else try(java.net.Socket socket=new java.net.Socket()) {
                                socket.connect(new java.net.InetSocketAddress(endpoint,destination),2000);
                                ok=true;
                            }
                            long elapsed=android.os.SystemClock.elapsedRealtime()-start;
                            result=endpoint.getHostAddress()+"\n"+text(ok?"Host replied":"No reply")+" · "+elapsed+" ms";
                        }
                    } catch(java.net.UnknownHostException e) {result=text("Could not resolve host");}
                    catch(java.io.IOException | SecurityException e) {result=e.getMessage();}
                    String message=result;
                    app.runOnUiThread(() -> {
                        if(dialog.isShowing()) {run.setEnabled(true);output.setText(message);}
                    });
                }).start();
            });
        });
    }

    private LinearLayout launcherBlock(LinearLayout parent,String title) {
        LinearLayout block=app.column();
        block.setPadding(app.dp(8),app.dp(4),app.dp(8),app.dp(8));
        block.setBackground(app.style.shape(TermianStyle.SURFACE,16));
        block.addView(app.label(title,16,TermianStyle.TEXT));
        add(parent,block);
        return block;
    }

    private EditText searchField(String hint,boolean launcher) {
        EditText search=new EditText(app);
        search.setTextSize(14);
        if(!launcher) {
            android.graphics.drawable.Drawable icon=app.style.icon("search",TermianStyle.MUTED).getDrawable().mutate();
            icon.setTint(TermianStyle.MUTED);
            icon.setBounds(0,0,app.dp(18),app.dp(18));
            search.setCompoundDrawables(icon,null,null,null);
            search.setCompoundDrawablePadding(app.dp(9));
        }
        search.setTypeface(app.style.text("",14,TermianStyle.TEXT,400).getTypeface());
        search.setSingleLine(true);
        search.setContentDescription(hint);
        search.setHint(hint);
        search.setTextColor(TermianStyle.TEXT);
        search.setHintTextColor(TermianStyle.MUTED);
        search.setPadding(app.dp(15),0,app.dp(10),0);
        int background=launcher ? TermianStyle.BAR : TermianStyle.INPUT;
        search.setBackground(app.style.shape(background,24));
        search.setOnFocusChangeListener((v,focused) -> {
            android.graphics.drawable.GradientDrawable shape=app.style.shape(background,24);
            shape.setStroke(app.dp(1),focused ? TermianStyle.GREEN : background);
            search.setBackground(shape);
        });
        return search;
    }

    private void watch(EditText search, Runnable changed) {
        search.addTextChangedListener(new TextWatcher() {
            public void beforeTextChanged(CharSequence s,int start,int count,int after) {}
            public void onTextChanged(CharSequence s,int start,int before,int count) { changed.run(); }
            public void afterTextChanged(Editable e) {}
        });
    }

    private void indexGroups() {
        parents.clear();
        counts.clear();
        nested.clear();
        java.util.Map<String,ArrayList<String>> children=new java.util.HashMap<>();
        java.util.Map<String,Integer> direct=new java.util.HashMap<>();
        JSONArray groups=list("groups"), hosts=list("hosts");
        for(int i=0;i<groups.length();i++) {
            JSONObject g=groups.optJSONObject(i);
            String id=value(g,"id"), parent=value(g,"parent");
            parents.put(id,parent);
            nested.add(parent);
            children.computeIfAbsent(parent,k -> new ArrayList<>()).add(id);
        }
        for(int i=0;i<hosts.length();i++) {
            String id=value(hosts.optJSONObject(i),"groupId");
            direct.put(id,direct.getOrDefault(id,0)+1);
        }
        if(!parents.containsKey(group)) group="";
        java.util.Set<String> visited=new java.util.HashSet<>();
        visited.add(group);
        ArrayList<String> first=children.get(group);
        if(first==null) return;
        for(String child:first) {
            java.util.ArrayDeque<String> pending=new java.util.ArrayDeque<>();
            pending.add(child);
            int count=0;
            while(!pending.isEmpty()) {
                String id=pending.removeLast();
                if(!visited.add(id)) continue;
                count+=direct.getOrDefault(id,0);
                if(children.containsKey(id)) pending.addAll(children.get(id));
            }
            counts.put(child,count);
        }
    }

    void render(LinearLayout container) {
        grid=app.getPreferences(android.content.Context.MODE_PRIVATE).getBoolean("grid:"+section,!showingHosts());
        sort=app.getPreferences(android.content.Context.MODE_PRIVATE).getInt("sort:"+section,0);
        data=app.call("vault","sort",sort);
        LinearLayout page=app.column();
        page.setFocusableInTouchMode(true);
        container.addView(page,new LinearLayout.LayoutParams(-1,-1));

        LinearLayout searchRow=new LinearLayout(app);
        searchRow.setGravity(android.view.Gravity.CENTER_VERTICAL);
        searchRow.setPadding(app.dp(12),app.dp(4),app.dp(12),0);
        boolean hosts=section.equals("Hosts");
        EditText search=searchField(hosts ? text("Name, address or group") : text("Search")+" "+text(section),false);
        search.setText(filter);
        searchRow.addView(search,new LinearLayout.LayoutParams(0,app.dp(44),1));
        if(hosts) {
            search.setImeOptions(android.view.inputmethod.EditorInfo.IME_ACTION_GO);
            search.setOnEditorActionListener((text,id,event) -> {openQuery(filter);return true;});
        }
        if(!section.equals("Logs")) {
            if(app.wide()) {
                View layout=app.style.iconAction(grid?"list":"grid",text(grid?"List view":"Grid view"),
                    app.style.glyphColor("grid"),44,18,this::toggleLayout);
                app.style.action(layout,TermianStyle.INPUT,22);
                LinearLayout.LayoutParams gap=new LinearLayout.LayoutParams(app.dp(44),app.dp(44));
                gap.leftMargin=app.dp(8);
                searchRow.addView(layout,gap);
            }
            View button=app.style.iconAction("filter",text("Filter"),TermianStyle.MUTED,44,19,this::viewOptions);
            app.style.action(button,TermianStyle.INPUT,22);
            LinearLayout.LayoutParams slot=new LinearLayout.LayoutParams(app.dp(44),app.dp(44));
            slot.leftMargin=app.dp(8);
            searchRow.addView(button,slot);
        }
        if(hosts && data.optBoolean("undo")) searchRow.addView(app.button(text("Undo"),() -> app.updateHosts(app.call("undo"))));
        toolbar(page);
        page.addView(searchRow);
        breadcrumbs=null;
        collapseButton=null;
        if(hosts && !data.has("error")) {
            indexGroups();
            if(list("hosts").length()>0) filterBar(page);
            if(!group.isEmpty()) breadcrumb(page);
        }
        content(page);
        if (!app.wide()) {
            LinearLayout nav=new LinearLayout(app);
            nav.setBackgroundColor(TermianStyle.BAR);
            nav.addView(app.style.destination("servers",text("Servers"),hosts,() -> openSection("Hosts")),new LinearLayout.LayoutParams(0,-1,1));
            nav.addView(app.style.destination("terminal",text("Terminal"),false,app::resumeTerminal),new LinearLayout.LayoutParams(0,-1,1));
            nav.addView(app.style.destination("cloud_sync",text("Sync"),false,app::cloudMenu),new LinearLayout.LayoutParams(0,-1,1));
            page.addView(nav,new LinearLayout.LayoutParams(-1,app.dp(62)));
        }
        watch(search,() -> {filter=MainActivity.value(search);fill();});
        fill();
    }

    boolean showingHosts() { return section.equals("Hosts"); }

    String sectionTitle() { return text(section); }

    void rail(LinearLayout items) {
        String[] labels={"Servers","Keys","Tunnels","Snippets","Host keys","Logs"};
        for(int i=0;i<SECTIONS.length;i++) {
            String name=SECTIONS[i];
            items.addView(app.style.destination(ICONS[i],text(labels[i]),section.equals(name),() -> openSection(name)),
                new LinearLayout.LayoutParams(-1,app.dp(62)));
        }
    }

    void addSections(LinearLayout items, boolean current) {
        for(int i=0;i<SECTIONS.length;i++) {
            String name=SECTIONS[i];
            app.drawerEntry(items,ICONS[i],text(name.equals("Hosts") ? "Servers" : name),current && section.equals(name),() -> openSection(name),null);
        }
    }

    void openSection(String name) {
        app.showVaultSection(() -> {
            if (!section.equals(name)) {
                section=name;
                filter="";
            }
        });
    }

    private void toolbar(LinearLayout page) {
        LinearLayout toolbar=new LinearLayout(app);
        toolbar.setGravity(android.view.Gravity.CENTER_VERTICAL);
        toolbar.setPadding(app.dp(12),app.dp(6),app.dp(12),0);
        TextView title=app.style.text(showingHosts()?text("Servers"):sectionTitle(),23,TermianStyle.TEXT,800);
        title.setSingleLine(true);
        title.setEllipsize(android.text.TextUtils.TruncateAt.END);
        title.setAutoSizeTextTypeUniformWithConfiguration(16,23,1,android.util.TypedValue.COMPLEX_UNIT_SP);
        LinearLayout heading=new LinearLayout(app);
        heading.setGravity(android.view.Gravity.CENTER_VERTICAL);
        toolbar.addView(heading,new LinearLayout.LayoutParams(0,-2,1));
        heading.addView(title);
        if(showingHosts()) {
            serverCount=app.style.text("",12,TermianStyle.MUTED,500);
            serverCount.setGravity(android.view.Gravity.CENTER);
            serverCount.setMinWidth(app.dp(34));
            serverCount.setPadding(app.dp(9),app.dp(4),app.dp(9),app.dp(4));
            serverCount.setBackground(app.style.shape(TermianStyle.INPUT,16));
            LinearLayout.LayoutParams count=new LinearLayout.LayoutParams(-2,-2);
            count.leftMargin=app.dp(8);
            heading.addView(serverCount,count);
            if(app.wide()) {
                LinearLayout.LayoutParams slot=new LinearLayout.LayoutParams(-2,app.dp(40));
                slot.rightMargin=app.dp(8);
                toolbar.addView(app.style.tool("terminal",text("Local Terminal"),TermianStyle.INPUT,app::localTerminal),slot);
            }
            LinearLayout create=new LinearLayout(app);
            create.setGravity(android.view.Gravity.CENTER_VERTICAL);
            create.setBackground(app.style.shape(TermianStyle.GREEN,22));
            TextView label=app.style.text(text("New Host"),13,TermianStyle.ON_ACCENT,700);
            label.setPadding(app.dp(16),0,app.dp(6),0);
            label.setGravity(android.view.Gravity.CENTER);
            label.setOnClickListener(v -> app.edit(null));
            app.style.action(label,0);
            create.addView(label,new LinearLayout.LayoutParams(-2,-1));
            create.addView(app.style.iconAction("caret_down",text("New host or group"),TermianStyle.ON_ACCENT,40,14,this::addRecord));
            toolbar.addView(create,new LinearLayout.LayoutParams(-2,app.dp(44)));
        } else if(!section.equals("Logs") && !section.equals("Known Hosts")) {
            View plus=app.style.iconAction("plus",text("New"),TermianStyle.ON_ACCENT,44,20,this::addRecord);
            app.style.action(plus,TermianStyle.GREEN,22);
            toolbar.addView(plus);
        }
        page.addView(toolbar,new LinearLayout.LayoutParams(-1,app.dp(60)));
    }

    private TextView chip(LinearLayout row,String name,boolean active,Runnable click) {
        TextView label=app.style.text(text(name),12,active ? TermianStyle.GREEN : TermianStyle.TEXT,500);
        label.setGravity(android.view.Gravity.CENTER);
        label.setPadding(app.dp(12),0,app.dp(12),0);
        label.setSelected(active);
        label.setOnClickListener(v -> click.run());
        app.style.action(label,active ? TermianStyle.ACTIVE : TermianStyle.INPUT,20);
        LinearLayout.LayoutParams slot=new LinearLayout.LayoutParams(-2,app.dp(36));
        slot.rightMargin=app.dp(7);
        row.addView(label,slot);
        return label;
    }

    private void filterBar(LinearLayout page) {
        android.widget.HorizontalScrollView scroll=new android.widget.HorizontalScrollView(app);
        scroll.setHorizontalScrollBarEnabled(false);
        LinearLayout row=new LinearLayout(app);
        row.setGravity(android.view.Gravity.CENTER_VERTICAL);
        row.setPadding(app.dp(12),app.dp(8),app.dp(6),app.dp(2));
        chip(row,"Favorites",favorites,() -> {favorites=!favorites;refresh();});
        chip(row,"Connected",connected,() -> {connected=!connected;refresh();});
        if(!grid) collapseButton=chip(row,"Collapse all",false,() -> {
            if(collapsed.isEmpty()) {
                collapsed.addAll(parents.keySet());
                collapsed.add("");
            } else collapsed.clear();
            fill();
        });
        scroll.addView(row);
        page.addView(scroll);
    }

    private void toggleLayout() {
        app.getPreferences(android.content.Context.MODE_PRIVATE).edit().putBoolean("grid:"+section,!grid).apply();
        refresh();
    }

    private void viewOptions() {
        ArrayList<String> filters=new ArrayList<>();
        filters.add(text(grid ? "List view" : "Grid view"));
        filters.add(text("Sort"));
        if(showingHosts()) {
            filters.add((favorites?"✓  ":"")+text("Favorites"));
            filters.add((connected?"✓  ":"")+text("Connected"));
        }
        String[] options=filters.toArray(new String[0]);
        new AlertDialog.Builder(app).setTitle(text("Filter")).setItems(options,(dialog,index) -> {
            if(index==0) {
                toggleLayout();
                return;
            }
            if(index==2 || index==3) {
                if(index==2) favorites=!favorites;
                else connected=!connected;
                refresh();
                return;
            }
            String[] order={text("Newest to oldest"),text("Oldest to newest"),text("A to Z"),text("Z to A"),
                text("Manual"),text("CPU"),text("RAM"),text("Disk"),text("Address")};
            if(!showingHosts()) order=java.util.Arrays.copyOf(order,4);
            new AlertDialog.Builder(app).setTitle(text("Sort")).setSingleChoiceItems(order,sort,(d,w) -> {
                app.getPreferences(android.content.Context.MODE_PRIVATE).edit().putInt("sort:"+section,w).apply();
                d.dismiss();
                refresh();
            }).show();
        }).show();
    }

    private void breadcrumb(LinearLayout page) {
        android.widget.HorizontalScrollView scroll=new android.widget.HorizontalScrollView(app);
        scroll.setHorizontalScrollBarEnabled(false);
        LinearLayout line=new LinearLayout(app);
        line.setGravity(android.view.Gravity.CENTER_VERTICAL);
        TextView root=app.label(text("All hosts"),14,TermianStyle.GREEN);
        root.setOnClickListener(v -> { group=""; refresh(); });
        line.addView(root);
        ArrayList<String> path=new ArrayList<>();
        java.util.Set<String> seen=new java.util.HashSet<>();
        for(String id=group;parents.containsKey(id) && seen.add(id);id=parents.get(id)) path.add(id);
        for(int i=path.size()-1;i>=0;i--) {
            String id=path.get(i);
            boolean current=id.equals(group);
            line.addView(app.label("›",14,TermianStyle.MUTED));
            TextView crumb=app.label(value(find("groups",id),"label"),14,current ? TermianStyle.TEXT : TermianStyle.GREEN);
            if(!current) crumb.setOnClickListener(v -> { group=id; refresh(); });
            line.addView(crumb);
        }
        scroll.addView(line);
        breadcrumbs=scroll;
        page.addView(scroll);
        scroll.post(() -> scroll.scrollTo(line.getWidth(),0));
    }

    private void content(LinearLayout container) {
        ScrollView scroll=new ScrollView(app);
        scroll.setFillViewport(true);
        rows=app.column();
        rows.setPadding(app.dp(12),app.dp(6),app.dp(12),app.dp(12));
        scroll.addView(rows);
        cardScroll=scroll;
        columns=1;
        scroll.addOnLayoutChangeListener((v,left,top,right,bottom,oldLeft,oldTop,oldRight,oldBottom) -> {
            if(cardScroll!=scroll) return;
            int count=grid ? Math.min(4,Math.max(1,(right-left-app.dp(16))/app.dp(228))) : 1;
            if(count!=columns) {
                columns=count;
                scroll.post(() -> {if(cardScroll==scroll) fill();});
            }
        });
        container.addView(scroll,new LinearLayout.LayoutParams(-1,0,1));
    }

    private static boolean contains(String text,String query) {
        return text.toLowerCase(Locale.ROOT).contains(query.toLowerCase(Locale.ROOT).trim());
    }

    static JSONArray forProtocol(JSONArray rows, String protocol) {
        JSONArray matches=new JSONArray();
        for (int i=0;i<rows.length();i++) {
            JSONObject row=rows.optJSONObject(i);
            if (protocol.equals(row.optString("protocol"))) matches.put(row);
        }
        return matches;
    }

    private ArrayList<JSONObject> matchingHosts(String query) {
        ArrayList<JSONObject> matches=new ArrayList<>();
        java.util.Set<String> groups=new java.util.HashSet<>();
        if(!query.isEmpty()) {
            JSONArray all=list("groups");
            for(int i=0;i<all.length();i++) {
                JSONObject g=all.optJSONObject(i);
                if(contains(value(g,"label"),query)) groups.add(value(g,"id"));
            }
        }
        for(JSONObject h:sorted("hosts")) {
            if(favorites && !h.optBoolean("favorite") || connected && !h.optBoolean("connected")) continue;
            if(groups.contains(value(h,"groupId")) || contains(h.optString("label"),query) || contains(h.optString("group"),query) ||
                contains(h.optString("environment"),query) || contains(h.optString("address"),query) || contains(value(h,"user"),query) ||
                contains(h.optString("protocol"),query) || contains(joinTags(h.optJSONArray("tags")),query)) matches.add(h);
        }
        return matches;
    }

    private void openLauncherQuery(String raw) {
        String query=raw.trim();
        JSONArray tabs=app.terminalTabs();
        for(int i=0;i<tabs.length();i++) {
            JSONObject tab=tabs.optJSONObject(i);
            if(tab!=null && tab.optString("label").equalsIgnoreCase(query)) {
                app.selectTab(tab.optString("id"));
                return;
            }
        }
        openQuery(query);
    }

    private void openQuery(String raw) {
        String query=raw.trim();
        if(query.isEmpty()) return;
        ArrayList<JSONObject> hosts=matchingHosts(query);
        if(!hosts.isEmpty()) app.connect(hosts.get(0));
        else app.quickConnect(query);
    }

    private JSONObject find(String kind, String id) {
        JSONArray collection = list(kind);
        for (int i=0;i<collection.length();i++)
            if (value(collection.optJSONObject(i),"id").equals(id)) return collection.optJSONObject(i);
        return null;
    }

    private void add(LinearLayout parent,View view) {
        LinearLayout.LayoutParams p = new LinearLayout.LayoutParams(-1,-2);
        p.bottomMargin = app.dp(4);
        parent.addView(view,p);
    }

    private boolean matches(String... fields) {
        for(String field:fields) if(contains(field,filter)) return true;
        return filter.trim().isEmpty();
    }

    private ArrayList<JSONObject> sorted(String kind) {
        ArrayList<JSONObject> records=new ArrayList<>();
        JSONArray array=list(kind);
        for(int i=0;i<array.length();i++) {
            JSONObject row=array.optJSONObject(i);
            if(row!=null) records.add(row);
        }
        if(sort>=4 && (kind.equals("hosts") || kind.equals("groups"))) return records;
        java.util.Comparator<JSONObject> compare;
        if(sort>=2) {
            compare=(left,right) -> value(left,"label").compareToIgnoreCase(value(right,"label"));
            if(sort==3) compare=compare.reversed();
        } else {
            java.util.Map<String,Integer> recent=new java.util.HashMap<>();
            if(kind.equals("hosts")) {
                JSONArray history=list("recent");
                for(int i=0;i<history.length();i++) recent.put(value(history.optJSONObject(i),"id"),history.length()-i);
            }
            compare=java.util.Comparator.comparingInt((JSONObject row) -> recent.getOrDefault(value(row,"id"),0))
                .thenComparingLong(row -> row.optLong("id",0));
            if(sort==0) compare=compare.reversed();
        }
        if(!kind.equals("known")) records.sort(compare);
        return records;
    }

    private void fill() {
        rows.removeAllViews();
        gridRow=null;
        used=0;
        if(data.has("error")) {
            rows.addView(app.label(data.optString("error"),15,TermianStyle.TEXT));
            return;
        }
        boolean searching=!filter.trim().isEmpty() || showingHosts() && (favorites || connected);
        if(breadcrumbs!=null) breadcrumbs.setVisibility(searching ? View.GONE : View.VISIBLE);
        switch(section) {
            case "Hosts":
                ArrayList<JSONObject> groups=sorted("groups");
                java.util.Map<String,ArrayList<JSONObject>> byGroup=new java.util.HashMap<>();
                ArrayList<JSONObject> visible=matchingHosts(filter);
                serverCount.setText((searching ? visible.size()+"/" : "")+list("hosts").length());
                if(collapseButton!=null) {
                    collapseButton.setVisibility(searching ? View.GONE : View.VISIBLE);
                    collapseButton.setText(text(collapsed.isEmpty() ? "Collapse all" : "Expand all"));
                }
                for(JSONObject h:visible) {
                    String parent=value(h,"groupId");
                    byGroup.computeIfAbsent(parents.containsKey(parent) ? parent : "",k -> new ArrayList<>()).add(h);
                }
                boolean hasGroups=false;
                for(JSONObject g:groups) {
                    String id=value(g,"id");
                    if(searching ? !byGroup.containsKey(id) : !group.equals(value(g,"parent"))) continue;
                    int count=searching ? byGroup.get(id).size() : counts.getOrDefault(id,0);
                    Runnable open=() -> {group=id;filter="";refresh();};
                    if(grid && !searching) {
                        if(!hasGroups) header(text("Groups"));
                        card(app.style.card("open_folder",TermianStyle.TILE,g.optString("label"),count+" "+text(count==1 ? "Host" : "Hosts"),
                            open,() -> groupEditor(g)));
                    } else {
                        boolean folder=!searching && nested.contains(id);
                        groupLine(id,g.optString("label"),count,folder ? open : null,() -> groupEditor(g));
                        if(!folder && byGroup.containsKey(id) && (searching || !collapsed.contains(id)))
                            for(JSONObject h:byGroup.get(id)) card(hostCard(h,true));
                    }
                    hasGroups=true;
                }
                String current=searching ? "" : group;
                if(byGroup.containsKey(current)) {
                    String label=current.isEmpty() ? text("Ungrouped") : value(find("groups",current),"label");
                    if(!grid) groupLine(current,label,byGroup.get(current).size(),null,null);
                    else if(hasGroups) header(label);
                    if(grid || searching || !collapsed.contains(current))
                        for(JSONObject h:byGroup.get(current)) card(hostCard(h,true));
                }
                break;
            case "Keychain":
                header(text("Keys"));collection("keys","keychain",this::keyEditor);
                header(text("Identities"));collection("identities","identity",this::identityEditor);
                break;
            case "Snippets":
                header(text("Packages"));collection("packages","group",this::packageEditor);
                header(text("Snippets"));collection("snippets","snippets",this::snippetMenu);
                break;
            case "Known Hosts":
                collection("known","known_hosts",row -> new AlertDialog.Builder(app).setTitle(row.optString("label"))
                    .setMessage(row.optString("subtitle")+"\n\n"+text("Forget this saved host key?"))
                    .setNegativeButton(text("Cancel"),null).setPositiveButton(text("Forget"),(d,w)->app.updateHosts(app.call("deleteKnown","id",value(row,"id")))).show());
                break;
            case "Port Forwarding":
                for(JSONObject r:sorted("rules")) {
                    if(!matches(r.optString("label"),r.optString("subtitle"))) continue;
                    boolean running=r.optBoolean("running");
                    String detail=running ? (r.isNull("activePort") ? text("Connecting…") : text("Active")+" · "+r.optInt("activePort"))
                        : r.optString("subtitle");
                    card(app.style.card("port_forwarding",running ? 0xff185a3f : TermianStyle.TILE,r.optString("label"),detail,
                        () -> ruleMenu(r),() -> ruleMenu(r)));
                }
                break;
            case "Logs": logRows();break;
        }
        endGrid();
        if(rows.getChildCount()!=0) return;
        if(showingHosts() && !searching && group.isEmpty() && list("hosts").length()==0) {
            LinearLayout empty=app.column();
            empty.setGravity(android.view.Gravity.CENTER);
            empty.setPadding(app.dp(16),app.dp(32),app.dp(16),app.dp(32));
            empty.addView(app.style.icon("servers",TermianStyle.GREEN),new LinearLayout.LayoutParams(app.dp(40),app.dp(40)));
            TextView title=app.label(text("No hosts yet"),18,TermianStyle.TEXT);
            title.setGravity(android.view.Gravity.CENTER);
            empty.addView(title);
            empty.addView(app.style.tool("download",text("Import SSH config"),TermianStyle.INPUT,app::importSsh),
                new LinearLayout.LayoutParams(-2,app.dp(44)));
            rows.addView(empty,new LinearLayout.LayoutParams(-1,-1));
        } else rows.addView(app.label(showingHosts() ? text("No hosts found") : text("No results"),15,TermianStyle.MUTED));
    }

    private void groupLine(String id,String name,int count,Runnable open,Runnable edit) {
        endGrid();
        LinearLayout row=new LinearLayout(app);
        row.setGravity(android.view.Gravity.CENTER_VERTICAL);
        row.setPadding(app.dp(6),0,app.dp(12),0);
        boolean closed=open!=null || collapsed.contains(id) && filter.trim().isEmpty();
        if(filter.trim().isEmpty() && !favorites && !connected) {
            View caret=app.style.icon("caret_down",TermianStyle.MUTED);
            if(closed) caret.setRotation(-90);
            row.addView(caret,new LinearLayout.LayoutParams(app.dp(12),app.dp(12)));
        }
        LinearLayout.LayoutParams folder=new LinearLayout.LayoutParams(app.dp(17),app.dp(17));
        folder.leftMargin=app.dp(9);
        row.addView(app.style.icon(closed ? "folder_outline" : "open_folder",app.style.glyphColor("folder")),folder);
        TextView title=app.style.text(name,13,TermianStyle.TEXT,500);
        title.setPadding(app.dp(8),0,app.dp(8),0);
        title.setSingleLine(true);
        title.setEllipsize(android.text.TextUtils.TruncateAt.END);
        row.addView(title,new LinearLayout.LayoutParams(0,-2,1));
        row.addView(app.style.text(Integer.toString(count),12,TermianStyle.MUTED,400));
        if(open!=null) row.setOnClickListener(v -> open.run());
        else if(filter.trim().isEmpty() && !favorites && !connected) row.setOnClickListener(v -> {
            if(!collapsed.remove(id)) collapsed.add(id);
            fill();
        });
        if(edit!=null) row.setOnLongClickListener(v -> { edit.run(); return true; });
        app.style.action(row,0);
        rows.addView(row,new LinearLayout.LayoutParams(-1,app.dp(42)));
    }


    private void card(View view) {
        if(!grid || columns==1 || section.equals("Logs")) {add(rows,view);return;}
        if(gridRow==null || used==columns) {
            gridRow=new LinearLayout(app);
            add(rows,gridRow);
            used=0;
        }
        LinearLayout.LayoutParams lp=new LinearLayout.LayoutParams(0,-2,1);
        if(used>0) lp.leftMargin=app.dp(8);
        gridRow.addView(view,lp);
        used++;
    }

    private void endGrid() {
        while(gridRow!=null && used<columns) {
            LinearLayout.LayoutParams lp=new LinearLayout.LayoutParams(0,1,1);
            lp.leftMargin=app.dp(8);
            gridRow.addView(new View(app),lp);
            used++;
        }
        gridRow=null;
    }

    private void header(String title) {
        endGrid();
        rows.addView(app.label(title,15,TermianStyle.TEXT));
    }

    private View hostCard(JSONObject host,boolean menu) {
        String address = host.optString("address");
        if (address.contains(":")) address = "["+address+"]";
        String tag=joinTags(host.optJSONArray("tags"));
        String username=value(host,"user");
        String detail=(username.isEmpty() ? "" : username+"@")+address;
        String protocol=host.optString("protocol","SSH");
        boolean desktop=!protocol.equals("SSH");
        detail+=":"+host.optInt("port",22);
        if(desktop && (app.wide() || TermianStyle.compact)) detail=protocol+"  ·  "+detail;
        boolean narrow=!app.wide() || grid;
        String environment=value(host,"environment"), hardware=value(host,"hardware");
        ArrayList<String> info=new ArrayList<>();
        if(desktop && !app.wide() && !TermianStyle.compact) info.add(protocol);
        if(narrow && !environment.isEmpty()) info.add(environment);
        if(!tag.isEmpty()) info.add(tag);
        if(!hardware.isEmpty()) info.add(hardware);
        String extra=String.join(" · ",info);
        if(!extra.isEmpty() && (!narrow || TermianStyle.compact)) detail+=" · "+extra;
        boolean last=app.wide() && list("recent").length()>0 && value(list("recent").optJSONObject(0),"id").equals(value(host,"id"));
        LinearLayout row=app.style.connection(host,app.style.hostIcon(host),
            host.optString("label").trim().isEmpty() ? host.optString("address") : host.optString("label"),detail,() -> app.connect(host),menu ? () -> hostMenu(host) : null,last);
        if(narrow && !TermianStyle.compact && !extra.isEmpty()) {
            TextView metadata=app.style.text(extra,11,TermianStyle.GREEN,500);
            metadata.setPadding(0,app.dp(2),0,0);
            metadata.setMaxLines(1);
            metadata.setEllipsize(android.text.TextUtils.TruncateAt.END);
            ((LinearLayout)row.getChildAt(1)).addView(metadata);
            row.setMinimumHeight(app.dp(76));
        }
        if(!narrow && !environment.isEmpty()) {
            TextView env=app.style.text(environment,11,TermianStyle.GREEN,500);
            env.setPadding(app.dp(7),app.dp(4),app.dp(7),app.dp(4));
            env.setSingleLine(true);
            env.setMaxWidth(app.dp(100));
            env.setEllipsize(android.text.TextUtils.TruncateAt.END);
            env.setBackground(app.style.shape(TermianStyle.INPUT,6));
            row.addView(env,2);
        }
        return row;
    }

    private void hostMenu(JSONObject host) {
        String[] actions={text("Connect"),text(host.optString("protocol").equals("SSH")?"Connect with SFTP":"Connection settings"),
            text("Quick Connect"),text("Move"),text("Ping"),text("Edit"),text("Duplicate")};
        new AlertDialog.Builder(app).setTitle(host.optString("label")).setItems(actions,(d,i) -> {
            if (i==actions.length-1) app.updateHosts(app.call("duplicateHost","id",host.optString("id")));
            else if (i==actions.length-2) app.edit(host);
            else if (i==actions.length-3) app.pingHost(host);
            else if (i==0) app.connect(host);
            else if(i==2) new DesktopConnect(app,this).quick(host.optString("address"));
            else if(i==3) move(host,false);
            else if(host.optString("protocol").equals("SSH")) app.openFiles(host);
            else new DesktopConnect(app,this).show(host,host.optString("protocol"),"");
        }).show();
    }

    private void addRecord() {
        switch(section) {
            case "Hosts": new AlertDialog.Builder(app).setTitle(text("New")).setItems(new String[]{text("Host"),text("Group"),text("Import SSH config")},(d,i) -> {
                if (i==0) app.edit(null);
                else if(i==1) groupEditor(null);
                else app.importSsh();
            }).show(); break;
            case "Keychain": new AlertDialog.Builder(app).setTitle(text("New")).setItems(new String[]{text("Key"),text("Identity")},(d,i) -> {
                if (i==0) keyEditor(null);
                else identityEditor(null);
            }).show(); break;
            case "Snippets": new AlertDialog.Builder(app).setTitle(text("New")).setItems(new String[]{text("Snippet"),text("Package")},(d,i) -> {
                if (i==0) snippetEditor(null);
                else packageEditor(null);
            }).show(); break;
            case "Port Forwarding": ruleEditor(null); break;
        }
    }

    private void collection(String name,String icon,java.util.function.Consumer<JSONObject> action) {
        for(JSONObject row:sorted(name)) {
            String label=row.optString(name.equals("snippets")?"display":"label");
            String detail=name.equals("packages") ? row.optInt("count")+" snippets" : value(row,"subtitle");
            if(matches(label,detail))
                card(app.style.connection(row,icon,label,detail,() -> action.accept(row),() -> action.accept(row),false));
        }
    }

    private void logRows() {
        JSONArray items=list("logs");
        for(int i=0;i<items.length();i++) {
            JSONObject row=items.optJSONObject(i);
            String detail=row.optString("subtitle")+"  ·  "+row.optString("device");
            if (!row.optString("comment").isEmpty()) detail+="\n"+row.optString("comment");
            if (matches(row.optString("label"),detail))
                add(rows,app.style.connection(row,row.optBoolean("saved")?"bookmark_filled":"logs",row.optString("label"),
                    detail, () -> app.openLog(row), () -> logMenu(row),false));
        }
        if (items.length()==0) rows.addView(app.label(text("No session logs"),15,TermianStyle.MUTED));
    }

    private void logMenu(JSONObject row) {
        new AlertDialog.Builder(app).setTitle(row.optString("label")).setItems(new String[]{text("Open log"),text("Save comment"),text("Remove bookmark")},(d,i) -> {
            if (i==0) app.openLog(row);
            if (i==1) {
                LinearLayout form=app.column();
                EditText note=field(form,text("Comment"),value(row,"comment"),true);
                editor(text("Saved comment"),form,null,"",() -> app.call("saveLog","id",value(row,"id"),"comment",MainActivity.value(note)));
            }
            if (i==2) app.updateHosts(app.call("unbookmarkLog","id",value(row,"id")));
        }).show();
    }

    private void snippetMenu(JSONObject row) {
        new AlertDialog.Builder(app).setTitle(row.optString("display")).setItems(new String[]{text("Run in selected terminal"),text("Edit")},(d,i) -> {
            if(i==0) new AlertDialog.Builder(app).setTitle(text("Run snippet?")).setMessage(row.optString("script"))
                .setNegativeButton(text("Cancel"),null).setPositiveButton(text("Run"),(a,b) -> app.runSnippet(row)).show();
            else snippetEditor(row);
        }).show();
    }

    private void ruleMenu(JSONObject row) {
        boolean running=row.optBoolean("running");
        new AlertDialog.Builder(app).setTitle(row.optString("label")).setItems(new String[]{running?text("Stop"):text("Start"),text("Edit")},(d,i) -> {
            if(i==0) app.allowNetwork(() -> {
                JSONObject result=app.call("forwardToggle","id",value(row,"id"));
                forwarding=true;
                app.updateHosts(result);
            });
            else ruleEditor(row);
        }).show();
    }

    void forwardEvents(JSONArray events) {
        for(int i=0;i<events.length();i++){
            JSONObject e=events.optJSONObject(i);
            String type=e.optString("type");
            if (type.equals("closed")||type.equals("active")) {
                app.toast(e.optString("value"));
                refresh();
            } else app.handle(e,"forwardAnswer",e.optString("id"));
        }
    }

    private EditText field(LinearLayout form,String label,String value,boolean multi) {
        EditText text=app.field(form,label,value,InputType.TYPE_CLASS_TEXT);
        if(multi) {
            text.setSingleLine(false);
            text.setInputType(InputType.TYPE_CLASS_TEXT|InputType.TYPE_TEXT_FLAG_MULTI_LINE | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
            text.setMinLines(3);
        }
        return text;
    }

    Spinner pick(LinearLayout form,String title,JSONArray choices,String initial) {
        return pick(form,title,choices,initial,true);
    }

    Spinner pick(LinearLayout form,String title,JSONArray choices,String initial,boolean optional) {
        ArrayList<String> names=new ArrayList<>(), ids=new ArrayList<>();
        if(optional) { names.add(text("None")); ids.add(""); }
        if(choices!=null) for(int i=0;i<choices.length();i++) {
            JSONObject row=choices.optJSONObject(i);
            names.add(row.optString("label",row.optString("name")));
            ids.add(row.optString("id"));
        }
        Spinner spin=spinner(form,title,names.toArray(new String[0]));
        spin.setTag(ids);
        spin.setSelection(Math.max(0,ids.indexOf(initial)));
        return spin;
    }

    Spinner spinner(LinearLayout form,String label,String[] options) {
        form.addView(app.fieldLabel(label));
        Spinner spin=new Spinner(app);
        ArrayAdapter<String> adapter=new ArrayAdapter<String>(app,android.R.layout.simple_spinner_dropdown_item,options) {
            @Override public View getView(int index,View recycled,android.view.ViewGroup parent) {
                TextView label=app.style.text(getItem(index),14,TermianStyle.TEXT,500);
                label.setSingleLine(true);
                label.setEllipsize(android.text.TextUtils.TruncateAt.END);
                label.setGravity(android.view.Gravity.CENTER_VERTICAL);
                label.setPadding(app.dp(14),0,app.dp(14),0);
                android.graphics.drawable.Drawable down=app.style.icon("caret_down",TermianStyle.MUTED).getDrawable().mutate();
                down.setTint(TermianStyle.MUTED);
                down.setBounds(0,0,app.dp(14),app.dp(14));
                label.setCompoundDrawables(null,null,down,null);
                label.setCompoundDrawablePadding(app.dp(6));
                return label;
            }
        };
        app.style.action(spin,TermianStyle.INPUT,12);
        spin.setAdapter(adapter);
        spin.setContentDescription(label);
        spin.setMinimumHeight(app.dp(48));
        form.addView(spin,new LinearLayout.LayoutParams(-1,-2));
        return spin;
    }

    static String choice(Spinner s) {
        Object values=s.getTag();
        int at=s.getSelectedItemPosition();
        if(values instanceof ArrayList && at>=0) return ((ArrayList<?>)values).get(at).toString();
        return "";
    }

    private void editor(String title,LinearLayout form,String deleteOp,String id,java.util.function.Supplier<JSONObject> save) {
        form.setPadding(app.dp(16),0,app.dp(16),app.dp(12));
        AlertDialog.Builder build=new AlertDialog.Builder(app).setTitle(title).setView(app.scroll(form))
            .setNegativeButton(text("Cancel"),null).setPositiveButton(text("Save"),null);
        if(deleteOp!=null&&!id.isEmpty()) build.setNeutralButton(text("Delete"),(d,w) ->
            new AlertDialog.Builder(app).setTitle(deleteOp.equals("deleteGroup")?text("Remove a group"):text("Delete this record?"))
            .setMessage(deleteOp.equals("deleteGroup")?text("Hosts in this group will move to the ungrouped list. Subgroups will move up one level."):null)
            .setNegativeButton(text("Cancel"),null).setPositiveButton(text("Delete"),(a,b)->app.updateHosts(app.call(deleteOp,"id",id))).show());
        AlertDialog dialog=build.show();
        dialog.getButton(-1).setOnClickListener(v -> {
            JSONObject response=save.get();
            if(response==null) return;
            if(response.has("error")) app.toast(response.optString("error"));
            else {dialog.dismiss(); app.updateHosts(response);}
        });
    }

    private void move(JSONObject row,boolean folder) {
        LinearLayout form=app.column();
        String id=value(row,"id");
        Spinner parent=pick(form,text("Parent group"),list("groups"),value(row,folder?"parent":"groupId"));
        LinearLayout positions=app.column();
        form.addView(positions);
        Spinner[] order={null};
        Runnable update=() -> {
            positions.removeAllViews();
            JSONArray siblings=new JSONArray();
            JSONArray all=list(folder?"groups":"hosts");
            for(int i=0;i<all.length();i++) {
                JSONObject other=all.optJSONObject(i);
                if(!id.equals(value(other,"id")) && choice(parent).equals(value(other,folder?"parent":"groupId"))) siblings.put(other);
            }
            order[0]=pick(positions,text("Move to position"),siblings,"");
        };
        update.run();
        parent.setOnItemSelectedListener(new android.widget.AdapterView.OnItemSelectedListener() {
            public void onItemSelected(android.widget.AdapterView<?> p,View v,int i,long item) { update.run(); }
            public void onNothingSelected(android.widget.AdapterView<?> p) {}
        });
        editor(text("Move"),form,null,"",() -> {
            JSONObject result=app.call("moveItem","id",id,"folder",folder,"parent",choice(parent),"target",choice(order[0]));
            if(!result.has("error")) app.getPreferences(android.content.Context.MODE_PRIVATE).edit().putInt("sort:Hosts",4).apply();
            return result;
        });
    }

    private void groupEditor(JSONObject row) {
        LinearLayout form=app.column();
        EditText label=field(form,text("Label"),value(row,"label"),false);
        Spinner parent=pick(form,text("Parent group"),list("groups"),row==null?group:value(row,"parent"));
        String id=value(row,"id");
        if(row!=null) form.addView(app.button(text("Move"),() -> move(row,true)));
        editor(text("Group"),form,"deleteGroup",id,() -> app.call("saveGroup","id",id,"label",MainActivity.value(label),"parent",choice(parent)));
    }

    private void identityEditor(JSONObject row) {
        LinearLayout form=app.column();
        EditText label=field(form,text("Label"),value(row,"label"),false);
        Spinner protocol=spinner(form,text("Type"),new String[]{"SSH","RDP"});
        protocol.setSelection("RDP".equals(value(row,"protocol")) ? 1 : 0);
        protocol.setEnabled(row==null);
        EditText user=field(form,text("Username"),value(row,"username"),false);
        EditText pass=app.field(form,text("Password"),"",MainActivity.PASSWORD);
        CheckBox clear=app.check(form,text("Remove saved password"));
        LinearLayout ssh=app.column(), rdp=app.column();
        form.addView(ssh);
        form.addView(rdp);
        Spinner key=pick(ssh,text("SSH key"),list("keys"),value(row,"key"));
        EditText domain=field(rdp,text("Domain"),value(row,"domain"),false);
        protocol.setOnItemSelectedListener(new android.widget.AdapterView.OnItemSelectedListener() {
            public void onItemSelected(android.widget.AdapterView<?> a,View v,int pos,long id) {
                ssh.setVisibility(pos==0 ? View.VISIBLE : View.GONE);
                rdp.setVisibility(pos==1 ? View.VISIBLE : View.GONE);
            }
            public void onNothingSelected(android.widget.AdapterView<?> a) {}
        });
        String id=value(row,"id");
        editor(text("Identity"),form,"deleteIdentity",id,() -> app.call("saveIdentity","id",id,"label",MainActivity.value(label),
            "protocol",protocol.getSelectedItem().toString(),"domain",MainActivity.value(domain),
            "username",MainActivity.value(user),"password",MainActivity.value(pass),"clearPassword",clear.isChecked(),"key",choice(key)));
    }

    private void keyEditor(JSONObject row) {
        LinearLayout form=app.column();
        EditText label=field(form,text("Label"),value(row,"label"),false);
        if(row!=null && !row.isNull("publicKey")) form.addView(app.button(text("Copy public key"),() -> {
            ClipboardManager clip=app.getSystemService(ClipboardManager.class);
            clip.setPrimaryClip(ClipData.newPlainText(text("SSH public key"),row.optString("publicKey")));
        }));
        EditText key=field(form,text("Private key"),"",true);
        key.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_MULTI_LINE | InputType.TYPE_TEXT_VARIATION_VISIBLE_PASSWORD | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
        EditText pass=app.field(form,text("Passphrase"),"",MainActivity.PASSWORD);
        CheckBox generate=app.check(form,text("Generate ED25519 key"));
        EditText cert=field(form,text("OpenSSH certificate"),value(row,"certificate"),true);
        String id=value(row,"id");
        editor(text("SSH key"),form,"deleteKey",id,() -> app.call("saveKey","id",id,"label",MainActivity.value(label),
            "privateKey",MainActivity.value(key),"password",MainActivity.value(pass),"generate",generate.isChecked(),"certificate",MainActivity.value(cert)));
    }

    private void packageEditor(JSONObject row) {
        LinearLayout form=app.column();
        EditText label=field(form,text("Label"),value(row,"label"),false);
        String id=value(row,"id");
        editor(text("Snippet package"),form,"deletePackage",id,() -> app.call("savePackage","id",id,"label",MainActivity.value(label)));
    }

    private void snippetEditor(JSONObject row) {
        LinearLayout form=app.column();
        EditText label=field(form,text("Label"),value(row,"label"),false);
        EditText script=field(form,text("Script"),value(row,"script"),true);
        Spinner pack=pick(form,text("Package"),list("packages"),value(row,"package"));
        String id=value(row,"id");
        editor(text("Snippet"),form,"deleteSnippet",id,() -> app.call("saveSnippet","id",id,"label",MainActivity.value(label),
            "script",MainActivity.value(script),"package",choice(pack)));
    }

    private void ruleEditor(JSONObject row) {
        LinearLayout form=app.column();
        EditText label=field(form,text("Label"),value(row,"label"),false);
        String[] kinds={"Local","Remote","Dynamic"};
        Spinner type=spinner(form,text("Type"),java.util.Arrays.stream(kinds).map(MainActivity::text).toArray(String[]::new));
        type.setSelection(value(row,"kind").equals("Remote")?1:value(row,"kind").equals("Dynamic")?2:0);
        Spinner host=pick(form,text("Host"),forProtocol(list("hosts"),"SSH"),value(row,"host"));
        EditText bind=field(form,text("Bind address"),row==null?"127.0.0.1":value(row,"bind"),false);
        EditText port=app.field(form,text("Listening port"),value(row,"port"),InputType.TYPE_CLASS_NUMBER);
        port.setHint(text("0 = choose an available port"));
        LinearLayout target=app.column();
        form.addView(target);
        EditText destination=field(target,text("Destination"),value(row,"destination"),false);
        EditText remote=app.field(target,text("Destination port"),value(row,"destinationPort"),InputType.TYPE_CLASS_NUMBER);
        target.setVisibility(type.getSelectedItemPosition()==2 ? View.GONE : View.VISIBLE);
        type.setOnItemSelectedListener(new android.widget.AdapterView.OnItemSelectedListener() {
            @Override public void onItemSelected(android.widget.AdapterView<?> parent, View item, int position, long value) {
                target.setVisibility(position==2 ? View.GONE : View.VISIBLE);
            }
            @Override public void onNothingSelected(android.widget.AdapterView<?> parent) {}
        });
        String id=value(row,"id");
        editor(text("Port forwarding rule"),form,"deleteRule",id,() -> {
            if (!validatePort(port,0)) return null;
            boolean dynamic=type.getSelectedItemPosition()==2;
            if (!dynamic) {
                if (MainActivity.value(destination).trim().isEmpty()) {
                    destination.setError(text("Enter a destination address"));
                    destination.requestFocus();
                    return null;
                }
                if (!validatePort(remote,1)) return null;
            }
            return app.call("saveRule","id",id,"kind",kinds[type.getSelectedItemPosition()],
                "label",MainActivity.value(label),"host",choice(host),"bind",MainActivity.value(bind),"port",MainActivity.value(port),
                "destination",dynamic ? "" : MainActivity.value(destination),
                "destinationPort",dynamic ? "" : MainActivity.value(remote));
        });
    }

    private static boolean validatePort(EditText field, int min) {
        try {
            int port=Integer.parseInt(MainActivity.value(field).trim());
            if (port>=min && port<=65535) return true;
        } catch (NumberFormatException ignored) {}
        field.setError(text("Enter a port from {min} to 65535").replace("{min}", Integer.toString(min)));
        field.requestFocus();
        return false;
    }

}
