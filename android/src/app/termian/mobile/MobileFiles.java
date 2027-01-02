package app.termian.mobile;

import static app.termian.mobile.MainActivity.text;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.Intent;
import android.net.Uri;
import android.provider.OpenableColumns;
import android.text.InputType;
import android.view.View;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.Switch;
import android.widget.TextView;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.InputStream;
import java.io.OutputStream;
import java.util.ArrayList;
import org.json.JSONArray;
import org.json.JSONObject;

final class MobileFiles {
    private static final int PICK = 41;
    private static final int CREATE = 42;
    private static final int PICK_TREE = 43;
    private static final int SAVE_TREE = 44;
    private final MainActivity app;
    final LinearLayout view;
    private final LinearLayout remote;
    private LinearLayout rows;
    private TextView activity, selectionCount;
    private LinearLayout connectionBar, selectionBar, crumbs, folderActions;
    private String path="/";
    private View backFolder, forwardFolder, fileActions, selectionActions;
    private String export, exportName;
    private boolean ready, documentBusy, showHidden;
    private boolean chooseAppAfterSave, attached, follow;
    private String externalText, terminalId, editName, editFolder, digest;
    private boolean external;
    private Uri editUri;
    private EditText editor;
    private AlertDialog editorDialog;
    private JSONObject current;
    private final java.util.LinkedHashSet<String> selected=new java.util.LinkedHashSet<>();
    private static final int EDIT_COPY=45, EDIT_APP=46;
    private MobileFileReader reader;
    boolean polling;
    private String tab="", title="";
    private final java.util.LinkedHashMap<String,MobileFiles> peers;

    MobileFiles(MainActivity app) {
        this(app,new java.util.LinkedHashMap<>());
    }

    private MobileFiles(MainActivity app,java.util.LinkedHashMap<String,MobileFiles> peers) {
        this.peers=peers;
        this.app = app;
        showHidden=app.getPreferences(Activity.MODE_PRIVATE).getBoolean("sftp:showHidden",false);
        view=app.column();
        remote=app.column();
        refreshChooser();
    }

    String chatId() { return ready ? "sftp:"+tab : ""; }

    private void select(MobileFiles other) {
        if(this==other || documentBusy || error(app.call("filesSelect","tab",other.tab))) return;
        closePreview();
        app.useFiles(other);
        if(other.ready) other.run("filesRefresh");
    }

    private void tabs() {
        ArrayList<MobileFiles> choices=new ArrayList<>(peers.values());
        String[] names=new String[choices.size()+1];
        names[0]="+ SFTP";
        for(int i=0;i<choices.size();i++) names[i+1]=(choices.get(i)==this?"✓  ":"")+choices.get(i).title;
        new AlertDialog.Builder(app).setTitle("SFTP").setItems(names,(d,i) -> {
            if(i>0) select(choices.get(i-1));
            else {
                JSONArray hosts=app.call("hosts").optJSONArray("hosts");
                if(hosts==null) return;
                JSONArray ssh=MobileVault.forProtocol(hosts,"SSH");
                String[] labels=new String[ssh.length()];
                for(int j=0;j<labels.length;j++) labels[j]=ssh.optJSONObject(j).optString("label");
                new AlertDialog.Builder(app).setTitle(text("Connect to host")).setItems(labels,(a,b) -> open(ssh.optJSONObject(b))).show();
            }
        }).show();
    }

    private void direct(JSONArray names,String root) {
        ArrayList<MobileFiles> targets=new ArrayList<>();
        for(MobileFiles other:peers.values()) if(other!=this && other.ready) targets.add(other);
        String[] labels=targets.stream().map(f -> f.title+" · "+f.path).toArray(String[]::new);
        new AlertDialog.Builder(app).setTitle(text("Direct SSH copy")).setItems(labels,(d,w) -> {
            MobileFiles to=targets.get(w);
            String dest=to.path;
            confirm("Direct SSH copy",text("The source server needs SSH key access to the destination and must trust its host key.")+
                "\n"+title+" → "+labels[w]+"\n"+names,() -> {
                showActivity(text("Direct SSH copy"));
                run("filesDirect","tab",to.tab,"folderPath",root,"destination",dest,"names",names);
            });
        }).show();
    }

    boolean canSwitchVault() { return !documentBusy; }

    boolean documentOperation() { return documentBusy; }

    void settings(LinearLayout card) {
        card.addView(app.label(text("Android opens saved files with apps chosen in the system file menu."),14,TermianStyle.MUTED));
        Switch hidden=new Switch(app);
        hidden.setText(text("Show Hidden Files"));
        hidden.setMinHeight(app.dp(48));
        hidden.setChecked(showHidden);
        card.addView(hidden,new LinearLayout.LayoutParams(-1,-2));
        hidden.setOnCheckedChangeListener((button, enabled) -> {
            if (!setHidden(enabled)) app.renderSettings();
        });
    }

    private boolean setHidden(boolean enabled) {
        if (polling) {
            JSONObject response=app.call("filesHidden","enabled",enabled);
            if (error(response)) return false;
            if (response.has("entries")) listing(response);
        }
        showHidden=enabled;
        app.getPreferences(Activity.MODE_PRIVATE).edit().putBoolean("sftp:showHidden",enabled).apply();
        return true;
    }

    void arrange(boolean wide) {
        view.removeAllViews();
        if (reader != null) {
            view.setOrientation(LinearLayout.VERTICAL);
            view.addView(reader.view, new LinearLayout.LayoutParams(-1, -1));
            return;
        }
        view.setOrientation(wide ? LinearLayout.HORIZONTAL : LinearLayout.VERTICAL);
        if(wide) {
            LinearLayout local=app.column();
            local.setBackgroundColor(TermianStyle.SIDEBAR);
            local.setPadding(app.dp(12),app.dp(8),app.dp(12),app.dp(8));
            local.addView(app.label(text("Local"),18,TermianStyle.TEXT));
            local.addView(app.label(text("Choose Android files or folders to upload."),13,TermianStyle.MUTED));
            local.addView(app.style.tool("upload",text("SELECT FILE"),TermianStyle.SURFACE,() -> chooseLocal(false)));
            local.addView(app.style.tool("group",text("SELECT FOLDER"),TermianStyle.SURFACE,() -> chooseLocal(true)));
            view.addView(local,new LinearLayout.LayoutParams(0,-1,1));
            View divider=new View(app);
            divider.setBackgroundColor(TermianStyle.BAR);
            view.addView(divider,new LinearLayout.LayoutParams(app.dp(1),-1));
        }
        LinearLayout.LayoutParams lp=new LinearLayout.LayoutParams(wide ? 0 : -1,wide ? -1 : 0,1);
        view.addView(remote,lp);
    }

    private void chooseLocal(boolean tree) {
        if(!ready) { app.toast(text("Connect to an SSH host first.")); return; }
        pick(tree);
    }

    void refreshChooser() {
        if(polling || documentBusy) return;
        remote.removeAllViews();
        remote.addView(app.label(text("Connect to host"),22,TermianStyle.TEXT));
        remote.addView(app.label(text("Select a saved host to browse its files."),13,TermianStyle.MUTED));
        ScrollView scroll=new ScrollView(app);
        LinearLayout items=app.column();
        items.setPadding(app.dp(12),0,app.dp(12),0);
        scroll.addView(items);
        JSONArray hosts=app.call("vault").optJSONArray("hosts");
        if(hosts!=null) for(int i=0;i<hosts.length();i++) {
            JSONObject host=hosts.optJSONObject(i);
            if (host.optString("protocol").equals("SSH"))
                add(items,app.style.connection(host,app.style.hostIcon(host),host.optString("label"),host.optString("address"),() -> open(host),null,false));
        }
        remote.addView(scroll,new LinearLayout.LayoutParams(-1,0,1));
    }

    boolean forTerminal(String id) {
        return polling && attached && id.equals(terminalId);
    }


    void openTerminal(String id,String title) {
        if (polling && ready && id.equals(terminalId)) { app.showFiles(); return; }
        for(MobileFiles peer:peers.values()) if(peer!=this && peer.forTerminal(id) && peer.ready) {
            select(peer);
            return;
        }
        open(MainActivity.obj("id",id,"label",title,"terminal",true));
    }

    void open(JSONObject host) {
        if (documentBusy) return;
        if(polling) new MobileFiles(app,peers).start(host);
        else start(host);
    }

    private void start(JSONObject host) {
        app.allowNetwork(() -> {
            boolean terminal=host.optBoolean("terminal");
            JSONObject response=app.call("filesOpen","id",host.optString("id"),"showHidden",showHidden,"terminal",terminal);
            if(error(response))return;
            closePreview();
            tab=response.optString("tab");
            title=host.optString("label");
            peers.put(tab,this);
            attached=terminal;
            terminalId=terminal?host.optString("id"):null;
            follow=false;
            selected.clear();
            current=null;
            polling=true;
            ready=false;
            chooseAppAfterSave=false;
            remote.removeAllViews();
            LinearLayout header=new LinearLayout(app);
            header.setGravity(android.view.Gravity.CENTER_VERTICAL);
            header.setBackgroundColor(TermianStyle.SIDEBAR);
            int flag=host.optInt("flag",-1);
            if(flag>=0) header.addView(app.style.flag(flag),new LinearLayout.LayoutParams(app.dp(20),app.dp(15)));
            TextView name=app.label(host.optString("label"),15,TermianStyle.GREEN);
            name.setSingleLine(true);
            name.setEllipsize(android.text.TextUtils.TruncateAt.END);
            name.setOnClickListener(v -> tabs());
            header.addView(name,new LinearLayout.LayoutParams(0,-2,1));
            header.addView(app.style.iconAction("plus",text("SFTP tabs"),this::tabs));
            header.addView(app.style.iconAction("upload",text("Upload"),() -> new AlertDialog.Builder(app).setTitle(text("Upload"))
                .setItems(new String[]{text("File"),text("Folder")},(d,w)->pick(w==1)).show()));
            header.addView(app.style.iconAction("close",text("Disconnect"),this::close));
            connectionBar=header;
            remote.addView(header,new LinearLayout.LayoutParams(-1,app.dp(48)));
            selectionBar=new LinearLayout(app);
            selectionBar.setGravity(android.view.Gravity.CENTER_VERTICAL);
            selectionBar.setBackgroundColor(TermianStyle.BAR);
            selectionBar.addView(app.style.iconAction("close",text("Clear selection"),this::clearSelection));
            selectionCount=app.label("",15,TermianStyle.TEXT);
            selectionBar.addView(selectionCount,new LinearLayout.LayoutParams(0,-2,1));
            selectionActions=app.style.iconAction("dots",text("File actions"),() -> fileMenu(null));
            selectionBar.addView(selectionActions);
            selectionBar.setVisibility(View.GONE);
            remote.addView(selectionBar,new LinearLayout.LayoutParams(-1,app.dp(48)));
            activity=app.label(text("Connecting…"),13,TermianStyle.MUTED);
            activity.setMaxLines(2);
            activity.setEllipsize(android.text.TextUtils.TruncateAt.END);
            remote.addView(activity);
            path="/";
            remote.setOnDragListener((v,event) -> {
                switch (event.getAction()) {
                    case android.view.DragEvent.ACTION_DRAG_STARTED:
                        return ready && !documentBusy && event.getClipDescription()!=null;
                    case android.view.DragEvent.ACTION_DROP:
                        if (!ready || documentBusy || event.getClipData().getItemCount()!=1) return false;
                        Uri uri=event.getClipData().getItemAt(0).getUri();
                        if (uri==null || !"content".equals(uri.getScheme())) return false;
                        android.view.DragAndDropPermissions grant=app.requestDragAndDropPermissions(event);
                        documentBusy=true;
                        importItem(uri,android.provider.DocumentsContract.isTreeUri(uri),grant);
                        return true;
                    default: return true;
                }
            });
            LinearLayout actions=new LinearLayout(app);
            folderActions=actions;
            actions.setGravity(android.view.Gravity.CENTER_VERTICAL);
            actions.setPadding(app.dp(4),0,app.dp(4),0);
            backFolder=app.style.iconAction("sftp_arrow",text("Back folder"),() -> run("filesBack"));
            forwardFolder=app.style.iconAction("sftp_arrow",text("Forward folder"),() -> run("filesForward"));
            forwardFolder.setRotation(180);
            navEnabled(backFolder,false);
            navEnabled(forwardFolder,false);
            actions.addView(backFolder);
            actions.addView(forwardFolder);
            actions.addView(app.style.iconAction("arrow_up",text("Up one level"),() -> run("filesUp")));
            actions.addView(new View(app),new LinearLayout.LayoutParams(0,1,1));
            actions.addView(app.style.iconAction("chat_refresh",text("Refresh"),() -> run("filesRefresh")));
            fileActions=app.style.iconAction("dots",text("File actions"),() -> fileMenu(null));
            actions.addView(fileActions);
            remote.addView(actions);
            ScrollView scroll=new ScrollView(app);
            rows=app.column();
            scroll.addView(rows);
            remote.addView(scroll,new LinearLayout.LayoutParams(-1,0,1));
            android.widget.HorizontalScrollView location=new android.widget.HorizontalScrollView(app);
            location.setBackgroundColor(TermianStyle.BAR);
            location.setHorizontalScrollBarEnabled(false);
            crumbs=new LinearLayout(app);
            crumbs.setGravity(android.view.Gravity.CENTER_VERTICAL);
            crumbs.setPadding(app.dp(8),0,app.dp(8),0);
            location.addView(crumbs,new android.widget.FrameLayout.LayoutParams(-2,-1));
            remote.addView(location,new LinearLayout.LayoutParams(-1,app.dp(48)));
            app.useFiles(this);
        });
    }

    private void close() {
        if (documentBusy) {app.toast(text("Finish the file picker or save operation first."));return;}
        closePreview();
        JSONObject result=app.call("filesClose");
        if(error(result)) return;
        peers.remove(tab);
        MobileFiles next=peers.get(result.optString("tab"));
        polling=false;
        ready=false;
        attached=false;
        terminalId=null;
        if(next!=null) {
            app.useFiles(next);
            if(next.ready) next.run("filesRefresh");
        } else {
            refreshChooser();
            app.filesClosed();
        }
    }

    private void add(LinearLayout into,android.view.View view) {
        LinearLayout.LayoutParams lp=new LinearLayout.LayoutParams(-1,-2);
        lp.bottomMargin=app.dp(5);
        into.addView(view,lp);
    }

    private boolean error(JSONObject result) {
        if (!result.has("error")) return false;
        app.toast(result.optString("error"));
        return true;
    }

    private void showActivity(String message) {
        activity.setText(message);
        activity.setVisibility(View.VISIBLE);
    }

    private void run(String operation,Object... values) {
        if (!ready) { app.toast(text("Connect to an SFTP host first.")); return; }
        if (documentBusy) { app.toast(text("Finish the current file operation first.")); return; }
        JSONObject result=app.call(operation,values);
        if (!error(result) && result.has("entries")) listing(result);
    }

    private void folderDialog(JSONObject file) {
        LinearLayout form=app.column();
        String folder=path;
        EditText text=app.field(form,text("Name"),file==null?"":file.optString("name"),InputType.TYPE_CLASS_TEXT);
        new AlertDialog.Builder(app).setTitle(file==null?text("New folder"):text("Rename")).setView(form)
            .setNegativeButton(text("Cancel"),null).setPositiveButton(text("Save"),(d,w) -> {
                String name=MainActivity.value(text);
                if(file==null)run("filesMkdir","newName",name,"folderPath",folder);
                else run("filesRename","name",file.optString("name"),"newName",name,"folderPath",folder);
            }).show();
    }

    private void navEnabled(View button,boolean enabled) {
        button.setEnabled(enabled);
        button.setAlpha(enabled ? 1f : .5f);
    }

    private void download(String name, boolean chooser) {
        if (!ready || documentBusy) { app.toast(text("Finish the current file operation first.")); return; }
        if (!error(app.call("filesDownload", "name", name))) chooseAppAfterSave = chooser;
    }

    private void preview(String name) {
        if (!ready || documentBusy || reader != null) return;
        JSONObject response = app.call("filesPreview", "name", name, "offset", 0);
        if (error(response)) return;
        reader = new MobileFileReader(app, name, response.optString("request"), this::closePreview);
        arrange(app.wide() && !app.filesDocked());
    }

    boolean back() {
        if(closePreview()) return true;
        if(!polling || selected.isEmpty()) return false;
        clearSelection();
        return true;
    }

    boolean closePreview() {
        if (reader == null) return false;
        reader = null;
        arrange(app.wide() && !app.filesDocked());
        return true;
    }

    private void prompt(String title,String initial,java.util.function.Consumer<String> submit) {
        LinearLayout form=app.column();
        EditText input=app.field(form,text(title),initial,InputType.TYPE_CLASS_TEXT|InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
        new AlertDialog.Builder(app).setView(form).setNegativeButton(text("Cancel"),null)
            .setPositiveButton(text("Apply"),(d,w) -> submit.accept(input.getText().toString())).show();
    }

    private void goToFolder() {
        prompt("Go to folder",path,p -> run("filesPath","path",p));
    }

    private void confirm(String title,String message,Runnable accept) {
        new AlertDialog.Builder(app).setTitle(text(title)).setMessage(message)
            .setNegativeButton(text("Cancel"),null).setPositiveButton(text(title),(d,w) -> accept.run()).show();
    }

    private void permissions(JSONArray names,String initial) {
        LinearLayout form=app.column();
        String folder=path;
        EditText mode=app.field(form,text("Octal mode"),initial,InputType.TYPE_CLASS_TEXT|InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
        String[] groups={"Owner","Group","Others"};
        String[] labels={"Read","Write","Execute"};
        android.widget.CheckBox[] flags=new android.widget.CheckBox[9];
        for(int i=0;i<9;i++) {
            if(i%3==0) {
                form.addView(app.label(text(groups[i/3]),14,TermianStyle.TEXT));
                form.addView(new LinearLayout(app));
            }
            LinearLayout row=(LinearLayout)form.getChildAt(form.getChildCount()-1);
            flags[i]=app.check(row,text(labels[i%3]));
            flags[i].setLayoutParams(new LinearLayout.LayoutParams(0,-2,1));
            flags[i].setOnClickListener(v -> {
                int bits=0;
                for(int k=0;k<9;k++) if(flags[k].isChecked()) bits|=0400>>k;
                String value=mode.getText().toString();
                if(value.matches("[0-7]{4}")) bits|=Integer.parseInt(value,8)&07000;
                mode.setText(String.format(java.util.Locale.ROOT,"%03o",bits));
            });
        }
        mode.addTextChangedListener(new android.text.TextWatcher(){
            public void beforeTextChanged(CharSequence s,int start,int count,int after){}
            public void onTextChanged(CharSequence s,int start,int before,int count){}
            public void afterTextChanged(android.text.Editable s){
                String v=s.toString();
                int bits=v.matches("[0-7]{1,4}")?Integer.parseInt(v,8):0;
                for(int k=0;k<9;k++) flags[k].setChecked(v.length()==9?v.charAt(k)=="rwxrwxrwx".charAt(k):(bits&(0400>>k))!=0);
            }
        });
        mode.setText(initial);
        new AlertDialog.Builder(app).setTitle(text("Edit permissions")).setView(form)
            .setNegativeButton(text("Cancel"),null).setPositiveButton(text("Apply"),(d,w) ->
                run("filesChmod","names",names,"mode",MainActivity.value(mode),"folderPath",folder)).show();
    }

    private void fileMenu(JSONObject file) {
        if(!ready || documentBusy) return;
        if(file!=null && !selected.isEmpty() && !selected.contains(file.optString("name"))) clearSelection();
        JSONArray names=new JSONArray(selected);
        if(names.length()==0 && file!=null) names.put(file.optString("name"));
        JSONObject first=file;
        if(first==null && names.length()>0 && current!=null) {
            JSONArray entries=current.optJSONArray("entries");
            for(int i=0;i<entries.length();i++) if(entries.optJSONObject(i).optString("name").equals(names.optString(0))) first=entries.optJSONObject(i);
        }
        JSONObject item=first;
        boolean one=names.length()==1 && item!=null;
        boolean folder=one && item.optBoolean("folder");
        boolean link=one && item.optBoolean("link");
        String name=one?item.optString("name"):"";
        String root=path;
        java.util.ArrayList<String> options=new java.util.ArrayList<>();
        if(one && !link) options.add("Create symbolic link");
        if(one && link) options.add("Link target");
        if(names.length()>0 && !link && peers.values().stream().anyMatch(f -> f!=this && f.ready)) options.add("Direct SSH copy");
        if(one && !link) {
            options.add("Open");
            if(!folder) java.util.Collections.addAll(options,"Edit","Edit in another app","Open with...","Create hard link");
        }
        if(names.length()==0 || folder && !link) options.add("Open terminal here");
        if(names.length()>0) {
            java.util.Collections.addAll(options,"Cut","Copy","Copy path","Download","Back up locally","Compress");
            if(!folder) options.add("Extract");
            if(one) options.add("Rename");
            if(!link) options.add("Edit permissions");
            options.add("Delete");
        }
        if(!selected.isEmpty()) options.add("Clear selection");
        java.util.Collections.addAll(options,"Select All","Paste","New file","New folder","Upload","Go to folder","Search","Disk usage","Sort");
        if(attached) java.util.Collections.addAll(options,"Go to shell directory","Follow terminal directory");
        options.add(showHidden?"Hide Hidden Files":"Show Hidden Files");
        options.add("Cancel transfer");
        String[] labels=options.stream().map(MainActivity::text).toArray(String[]::new);
        if(attached && follow) labels[options.indexOf("Follow terminal directory")]=text("Stop following terminal directory");
        android.widget.PopupMenu popup=new android.widget.PopupMenu(app,selected.isEmpty()?fileActions:selectionActions);
        for(int i=0;i<labels.length;i++) popup.getMenu().add(0,i,i,labels[i]);
        popup.setOnMenuItemClickListener(choice -> {
            if(!root.equals(path)) { app.toast(text("Folder changed.")); return true; }
            String cmd=options.get(choice.getItemId());
            switch(cmd) {
                case "Open": if(folder) run("filesFolder","name",name); else preview(name); break;
                case "Edit": case "Edit in another app": edit(name,cmd.equals("Edit in another app")); break;
                case "Open with...": download(name,true); break;
                case "Open terminal here": app.allowNetwork(() -> app.useTab(app.call("filesTerminal","name",name))); break;
                case "New folder": folderDialog(null); break;
                case "Rename": folderDialog(item); break;
                case "New file": prompt(cmd,"",v -> run("filesCreate","newName",v,"folderPath",root)); break;
                case "Direct SSH copy": direct(names,root); break;
                case "Link target": new AlertDialog.Builder(app).setTitle(name).setMessage(MainActivity.fieldValue(item,"target"))
                    .setPositiveButton("OK",null).show(); break;
                case "Create symbolic link": prompt(cmd,name+".link",v -> run("filesSymlink","name",name,"newName",v,"folderPath",root)); break;
                case "Create hard link": prompt(cmd,name+".link",v -> run("filesLink","name",name,"newName",v,"folderPath",root)); break;
                case "Edit permissions": permissions(names,MainActivity.fieldValue(item,"mode")); break;
                case "Delete": confirm(cmd,text("Delete selected items and their contents?")+"\n"+names.toString(),() -> run("filesDelete","names",names,"folderPath",root)); break;
                case "Copy": case "Cut":
                    run("filesClipboard","names",names,"cut",cmd.equals("Cut"));
                    clearSelection();
                    break;
                case "Copy path":
                    java.util.ArrayList<String> paths=new java.util.ArrayList<>();
                    for(int i=0;i<names.length();i++) paths.add(root+(root.endsWith("/")?"":"/")+names.optString(i));
                    app.getSystemService(android.content.ClipboardManager.class).setPrimaryClip(android.content.ClipData.newPlainText(text(cmd),String.join("\n",paths)));
                    break;
                case "Paste": run("filesPaste"); break;
                case "Download": if(one) { download(name,false); break; }
                case "Back up locally": run("filesBatch","names",names,"backup",cmd.equals("Back up locally")); break;
                case "Upload": new AlertDialog.Builder(app).setTitle(text(cmd)).setItems(new String[]{text("File"),text("Folder")},(a,i)->pick(i==1)).show(); break;
                case "Compress": prompt(cmd,(one?name:"archive")+".zip",v -> run("filesCompress","names",names,"newName",v,"folderPath",root)); break;
                case "Extract": run("filesExtract","names",names); break;
                case "Go to folder": goToFolder(); break;
                case "Search": prompt(cmd,"",v -> run("filesSearch","query",v)); break;
                case "Disk usage": run("filesUsage"); break;
                case "Sort":
                    String[] keys={"Name","Type","Size"};
                    new AlertDialog.Builder(app).setTitle(text(cmd)).setItems(java.util.Arrays.stream(keys).map(MainActivity::text).toArray(String[]::new),
                        (a,i) -> run("filesSort","by",keys[i])).show();
                    break;
                case "Select All":
                    if(current!=null) {
                        JSONArray entries=current.optJSONArray("entries");
                        for(int i=0;i<entries.length();i++) selected.add(entries.optJSONObject(i).optString("name"));
                        drawRows();
                    }
                    break;
                case "Clear selection": clearSelection(); break;
                case "Go to shell directory": run("filesCwd"); break;
                case "Follow terminal directory":
                    if(follow) setFollow(false);
                    else confirm("Enable shell integration",text("Return to an empty Bash, Zsh or Fish prompt. Termian will install command tracking for this session."),() -> setFollow(true));
                    break;
                case "Cancel transfer": run("filesControl","retry",false); break;
                default: setHidden(!showHidden);
            }
            return true;
        });
        popup.show();
    }

    private void setFollow(boolean enabled) {
        if(!error(app.call("filesFollow","enabled",enabled))) follow=enabled;
    }

    private void clearSelection() {
        selected.clear();
        if(current!=null) drawRows();
    }

    private void listing(JSONObject listing) {
        current=listing;
        clearSelection();
    }

    private void location(String folder) {
        path=folder;
        crumbs.removeAllViews();
        crumbs.addView(app.style.iconAction("folder",text("Go to folder"),this::goToFolder));
        if(folder.startsWith("/")) addCrumb("/","/");
        int start=0;
        for(String part:folder.split("/")) {
            int end=start+part.length();
            if(!part.isEmpty()) addCrumb(part,folder.substring(0,end));
            start=end+1;
        }
        android.widget.HorizontalScrollView location=(android.widget.HorizontalScrollView)crumbs.getParent();
        location.post(() -> location.fullScroll(View.FOCUS_RIGHT));
    }

    private void addCrumb(String name,String target) {
        boolean last=target.equals(path);
        TextView label=app.style.text(name,13,last?TermianStyle.TEXT:TermianStyle.MUTED,500);
        label.setGravity(android.view.Gravity.CENTER);
        label.setPadding(app.dp(9),0,app.dp(9),0);
        label.setOnClickListener(v -> {
            if(last) goToFolder();
            else run("filesPath","path",target);
        });
        app.style.action(label,0);
        crumbs.addView(label,new LinearLayout.LayoutParams(-2,-1));
        if(!last) crumbs.addView(app.style.icon("sftp_chevron",TermianStyle.MUTED),
            new LinearLayout.LayoutParams(app.dp(11),app.dp(11)));
    }

    private void drawRows() {
        JSONObject listing=current;
        String folder=listing.optString("path");
        if(crumbs.getChildCount()==0 || !folder.equals(path)) location(folder);
        connectionBar.setVisibility(selected.isEmpty()?View.VISIBLE:View.GONE);
        folderActions.setVisibility(connectionBar.getVisibility());
        selectionBar.setVisibility(selected.isEmpty()?View.GONE:View.VISIBLE);
        selectionCount.setText(text("Selection")+": "+selected.size());
        navEnabled(backFolder,listing.optBoolean("canBack"));
        navEnabled(forwardFolder,listing.optBoolean("canForward"));
        rows.removeAllViews();
        JSONArray entries=listing.optJSONArray("entries");
        for (int j=0;j<entries.length();j++) {
            JSONObject f=entries.optJSONObject(j);
            boolean link=f.optBoolean("link");
            boolean dir=f.optBoolean("folder") && !link;
            String name=f.optString("name");
            Runnable toggle=() -> {
                if(!selected.add(name)) selected.remove(name);
                drawRows();
            };
            View card=app.style.fileRow(f,selected.contains(name),() -> {
                if (!selected.isEmpty()) toggle.run();
                else if (dir) run("filesFolder","name",name);
                else if (link) fileMenu(f);
                else preview(name);
            },toggle);
            if(j>0) {
                View line=new View(app);
                line.setBackgroundColor(TermianStyle.INPUT);
                LinearLayout.LayoutParams lp=new LinearLayout.LayoutParams(-1,1);
                lp.leftMargin=app.dp(58);
                rows.addView(line,lp);
            }
            rows.addView(card);
        }
        if (entries.length()==0) rows.addView(app.label(text("Folder is empty"),15,TermianStyle.MUTED));
    }

    private void edit(String name,boolean otherApp) {
        editFolder=path;
        if(error(app.call("filesEdit","name",name,"path",editFolder))) return;
        editName=name;
        external=otherApp;
        documentBusy=true;
    }

    private void showEditor(String content) {
        editor=new EditText(app);
        editor.setSaveEnabled(false);
        editor.setInputType(InputType.TYPE_CLASS_TEXT|InputType.TYPE_TEXT_FLAG_MULTI_LINE|InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
        editor.setTypeface(android.graphics.Typeface.MONOSPACE);
        editor.setGravity(android.view.Gravity.TOP);
        editor.setText(content);
        editorDialog=new AlertDialog.Builder(app).setTitle(editName).setView(editor)
            .setNegativeButton(text("Cancel"),null).setPositiveButton(text("Save"),null)
            .setOnDismissListener(d -> { editorDialog=null; editor=null; documentBusy=false; }).show();
        editorDialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(v -> {
            if(!error(app.call("filesSave","name",editName,"path",editFolder,"digest",digest,"text",editor.getText().toString()))) {
                editor.setEnabled(false);
                v.setEnabled(false);
                editorDialog.setCancelable(false);
                editorDialog.getButton(AlertDialog.BUTTON_NEGATIVE).setEnabled(false);
            }
        });
    }

    private void editResult(int request,int result,Intent data) {
        if(request==EDIT_COPY) {
            if(result!=Activity.RESULT_OK || data==null || data.getData()==null) {
                documentBusy=false;
                externalText=null;
                return;
            }
            Uri uri=data.getData();
            String content=externalText;
            externalText=null;
            new Thread(() -> {
                try(OutputStream out=app.getContentResolver().openOutputStream(uri,"wt")) {
                    out.write(content.getBytes(java.nio.charset.StandardCharsets.UTF_8));
                } catch(Exception e) {
                    app.runOnUiThread(() -> editFailed("Could not save the file."));
                    return;
                }
                app.runOnUiThread(() -> {
                    if(app.isDestroyed() || app.privacyLocked()) { documentBusy=false; return; }
                    editUri=uri;
                    Intent edit=new Intent(Intent.ACTION_EDIT).setDataAndType(uri,"text/plain")
                        .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION|Intent.FLAG_GRANT_WRITE_URI_PERMISSION);
                    try { app.startActivityForResult(Intent.createChooser(edit,text("Edit in another app")),EDIT_APP); }
                    catch(RuntimeException e) { editFailed("No app could open the saved file."); }
                });
            }).start();
        } else if(editUri!=null) {
            Uri uri=editUri;
            editUri=null;
            new Thread(() -> {
                try(InputStream in=app.getContentResolver().openInputStream(uri);
                    java.io.ByteArrayOutputStream bytes=new java.io.ByteArrayOutputStream()) {
                    byte[] chunk=new byte[8192];
                    int n;
                    while((n=in.read(chunk))!=-1) {
                        if(bytes.size()+n>1048576) throw new java.io.IOException();
                        bytes.write(chunk,0,n);
                    }
                    String content=java.nio.charset.StandardCharsets.UTF_8.newDecoder()
                        .decode(java.nio.ByteBuffer.wrap(bytes.toByteArray())).toString();
                    app.runOnUiThread(() -> {
                        if(app.isDestroyed() || app.privacyLocked()) { documentBusy=false; return; }
                        showEditor(content);
                    });
                } catch(Exception e) { app.runOnUiThread(() -> editFailed("Could not read the selected item.")); }
            }).start();
        }
    }

    private void editFailed(String message) {
        documentBusy=false;
        editUri=null;
        app.toast(text(message));
    }

    private void results(JSONArray entries) {
        String[] labels=new String[entries.length()];
        for(int i=0;i<entries.length();i++) {
            JSONObject e=entries.optJSONObject(i);
            labels[i]=e.optString("path")+"   "+e.optString("size");
        }
        new AlertDialog.Builder(app).setTitle(text("Go to folder")).setItems(labels,(d,i) -> {
            JSONObject entry=entries.optJSONObject(i);
            String p=entry.optString("path");
            if(!entry.optBoolean("folder")) p=p.substring(0,Math.max(1,p.lastIndexOf('/')));
            run("filesPath","path",p);
        }).setNegativeButton(text("Cancel"),null).show();
    }

    void events(JSONArray events) {
        for(int i=0;i<events.length();i++) {
            JSONObject e=events.optJSONObject(i);
            switch(e.optString("type")) {
                case "conflict":
                    new AlertDialog.Builder(app).setTitle(text("Replace existing item")).setMessage(e.optString("path"))
                        .setNegativeButton(text("Cancel"),(d,w) -> run("filesConflict","replace",false))
                        .setOnCancelListener(d -> run("filesConflict","replace",false))
                        .setPositiveButton(text("Replace"),(d,w) -> run("filesConflict","replace",true)).show();
                    break;
                case "results": results(e.optJSONArray("entries")); break;
                case "edit":
                    digest=e.optString("digest");
                    if(external) {
                        externalText=e.optString("text");
                        app.startActivityForResult(new Intent(Intent.ACTION_CREATE_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE)
                            .setType("text/plain").putExtra(Intent.EXTRA_TITLE,editName),EDIT_COPY);
                    } else showEditor(e.optString("text"));
                    break;
                case "saved":
                    if(editorDialog!=null) editorDialog.dismiss();
                    break;
                case "editError":
                    if(editorDialog!=null) {
                        editor.setEnabled(true);
                        editorDialog.setCancelable(true);
                        editorDialog.getButton(AlertDialog.BUTTON_POSITIVE).setEnabled(true);
                        editorDialog.getButton(AlertDialog.BUTTON_NEGATIVE).setEnabled(true);
                    } else documentBusy=false;
                    app.toast(e.optString("value"));
                    break;
                case "connected": ready=true;activity.setVisibility(View.GONE);break;
                case "listing": listing(e); break;
                case "progress": showActivity(e.optString("value"));break;
                case "retry": new AlertDialog.Builder(app).setTitle(text("Transfer stopped")).setMessage(e.optString("value"))
                    .setNegativeButton(text("Cancel"),(d,w) -> run("filesControl","retry",false))
                    .setPositiveButton(text("Retry"),(d,w) -> run("filesControl","retry",true))
                    .setOnCancelListener(d -> run("filesControl","retry",false)).show();break;
                case "export": save(e.optString("name"),e.optString("path"),e.optBoolean("tree"));break;
                case "preview": if (reader != null) reader.receive(e); break;
                case "closed":
                    ready=false;
                    showActivity(e.optString("value"));
                    if (reader != null) reader.disconnected(e.optString("value"));
                    break;
                case "error": case "transferDone": showActivity(text(e.optString("value")));break;
                default: app.handle(e,"filesAnswer",""); break;
            }
        }
    }

    private void pick(boolean tree) {
        if(!ready||documentBusy)return;
        documentBusy=true;
        Intent request=tree ? new Intent(Intent.ACTION_OPEN_DOCUMENT_TREE) :
            new Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("*/*");
        app.startActivityForResult(request,tree ? PICK_TREE : PICK);
    }

    private static String contentType(String name) {
        int dot=name.lastIndexOf('.');
        String type=dot<0 ? null : android.webkit.MimeTypeMap.getSingleton().getMimeTypeFromExtension(
            name.substring(dot+1).toLowerCase(java.util.Locale.ROOT));
        return type==null ? "application/octet-stream" : type;
    }

    private void openSaved(Uri document,String name) {
        Intent view=new Intent(Intent.ACTION_VIEW).setDataAndType(document,contentType(name))
            .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
        view.setClipData(android.content.ClipData.newRawUri(name,document));
        try { app.startActivity(Intent.createChooser(view,text("Open with..."))); }
        catch (android.content.ActivityNotFoundException | SecurityException error) {
            app.toast(text("No app could open the saved file."));
        }
    }

    private void save(String name,String local,boolean tree) {
        export=local;
        exportName=name;
        documentBusy=true;
        Intent request=tree ? new Intent(Intent.ACTION_OPEN_DOCUMENT_TREE) :
            new Intent(Intent.ACTION_CREATE_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE)
                .setType(contentType(name)).putExtra(Intent.EXTRA_TITLE,name);
        app.startActivityForResult(request,tree ? SAVE_TREE : CREATE);
    }

    void result(int request,int result,Intent intent) {
        if(request==EDIT_COPY || request==EDIT_APP) { editResult(request,result,intent); return; }
        boolean download=request==CREATE||request==SAVE_TREE;
        boolean tree=request==PICK_TREE||request==SAVE_TREE;
        if(!download&&request!=PICK&&request!=PICK_TREE)return;
        if(result!=Activity.RESULT_OK || intent==null || intent.getData()==null) {
            if (download) {
                app.call("filesRelease");
                chooseAppAfterSave=false;
            }
            documentBusy=false;
            return;
        }
        Uri document=intent.getData();
        if(download) {
            String source=export, name=exportName;
            boolean open=chooseAppAfterSave;
            chooseAppAfterSave=false;
            new Thread(() -> {
                String problem=null;
                try {
                    if (tree) new DocumentTree(app.getContentResolver(),document).exportFrom(java.nio.file.Paths.get(source),name);
                    else try(InputStream in=new FileInputStream(source);
                        OutputStream out=app.getContentResolver().openOutputStream(document,"wt")) { DocumentTree.copy(in,out); }
                } catch(Exception e){ problem=tree ? text("Could not save the folder. Check the selected location for copied files.") : text("Could not save the file."); }
                String error=problem;
                app.runOnUiThread(() -> {
                    app.call("filesRelease");
                    documentBusy=false;
                    showActivity(error==null?text("Download saved"):error);
                    if (error==null && !tree && open && !app.isFinishing() && !app.privacyLocked())
                        openSaved(document,name);
                });
            }).start();
        } else importItem(document,tree,null);
    }

    private void importItem(Uri document,boolean tree,android.view.DragAndDropPermissions grant) {
            String folder=path;
            JSONObject target=app.call("filesTemp","tree",tree);
            if(error(target)){documentBusy=false;if(grant!=null)grant.release();return;}
            String staged=target.optString("path");
            new Thread(() -> {
                String name="upload";
                try {
                    if(tree) name=new DocumentTree(app.getContentResolver(),document).importInto(java.nio.file.Paths.get(staged));
                    else {
                        try(android.database.Cursor cursor=app.getContentResolver().query(document,new String[]{OpenableColumns.DISPLAY_NAME},null,null,null)){
                            if(cursor!=null&&cursor.moveToFirst()&&cursor.getString(0)!=null)name=cursor.getString(0);
                        } catch(RuntimeException ignored){}
                        try(InputStream in=app.getContentResolver().openInputStream(document);
                            OutputStream out=new FileOutputStream(staged)) { DocumentTree.copy(in,out); }
                    }
                } catch(Exception e) {
                    app.runOnUiThread(() -> {documentBusy=false; showActivity(text("Could not read the selected item."));});
                    return;
                } finally { if(grant!=null) grant.release(); }
                String label=name;
                app.runOnUiThread(() -> {
                    documentBusy=false;
                    LinearLayout form=app.column();
                    EditText title=app.field(form,text("Remote name"),label,InputType.TYPE_CLASS_TEXT);
                    android.widget.CheckBox replace=app.check(form,text("Replace existing item"));
                    new AlertDialog.Builder(app).setTitle(tree ? text("Upload folder") : text("Upload file")).setView(form)
                        .setNegativeButton(text("Cancel"),null).setPositiveButton(text("Upload"),(d,w) ->
                            run("filesUpload","folderPath",folder,"tree",tree,"newName",MainActivity.value(title),"replace",replace.isChecked())).show();
                });
            }).start();
    }
}
