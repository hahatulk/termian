package app.termian.mobile;

import android.app.AlertDialog;
import android.graphics.Typeface;
import android.text.InputType;
import android.view.Gravity;
import android.view.View;
import android.widget.Button;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;
import org.json.JSONArray;
import org.json.JSONObject;

import static app.termian.mobile.MainActivity.text;
import static app.termian.mobile.MainActivity.fieldValue;
import static app.termian.mobile.TermianStyle.*;

final class MobileAssistant {

    private final MainActivity app;
    final String id;
    private final JSONArray providers;
    final LinearLayout view;
    private JSONObject state;
    private EditText draft, base, key, model;
    private boolean settings, local, answer, diagnostics;
    private JSONArray presets, sources;
    private JSONObject review;
    private boolean continuing;
    private int provider;
    private ScrollView transcriptScroll;
    private Progress live;

    MobileAssistant(MainActivity app, String id) {
        this.app = app;
        this.id = id;
        JSONObject initial=call("state");
        providers=app.call("aiProviders").optJSONArray("providers");
        view = app.column();
        view.setBackgroundColor(BG);
        int p = app.dp(10);
        view.setPadding(p,0,p,p);
        view.addOnLayoutChangeListener((v,l,t,r,b,ol,ot,or,ob) -> {
            if (draft!=null && b-t!=ob-ot) draft.setMaxLines(b-t<app.dp(260) ? 1 : 4);
        });
        update(initial);
    }

    private JSONObject call(String action, Object... fields) {
        Object[] args = new Object[4 + fields.length];
        args[0]="id"; args[1]=id;
        args[2]="action"; args[3]=action;
        System.arraycopy(fields,0,args,4,fields.length);
        return app.call("assistant",args);
    }

    boolean available() { return state!=null; }

    private void saveDraft() {
        if (draft != null && draft.isEnabled()) call("draft","draft",value(draft));
    }

    void poll() {
        if (state == null) return;
        if (!app.currentAssistant(this)) { app.hideAssistant(); return; }
        JSONObject change = call("poll");
        if (change.has("error")) {
            app.hideAssistant();
        } else if (change.has("enabled")) {
            if (!settings || state.optBoolean("pending")) update(change);
        } else if (live!=null && change.optJSONObject("live")!=null) {
            ScrollView scroll=transcriptScroll;
            boolean follow=scroll.getChildAt(0).getHeight()-scroll.getScrollY()-scroll.getHeight()<=app.dp(24);
            live.set(change.optJSONObject("live"));
            if(follow) scroll.post(() -> scroll.fullScroll(View.FOCUS_DOWN));
        }
    }

    private String value(EditText input) {
        return input == null ? "" : MainActivity.value(input);
    }

    private Button button(String label, boolean primary, Runnable click) {
        Button b = app.button(text(label), click);
        app.style.action(b,primary ? GREEN : INPUT);
        return b;
    }

    private void update(JSONObject next) {
        if (next.has("error")) {
            app.toast(next.optString("error"));
            return;
        }
        if (next.has("local")) local=next.optBoolean("local");
        if (next.has("presets")) presets=next.optJSONArray("presets");
        if (next.has("sources")) sources=next.optJSONArray("sources");
        if (state!=null && next.optInt("current")!=state.optInt("current")) {
            answer=next.optJSONArray("history")!=null && next.optJSONArray("history").length()>0;
        }
        if(next.optJSONObject("live")!=null) answer=true;
        state = next;
        if (!state.optBoolean("enabled")) { settings=false; answer=false; review=null; }
        else if (!state.isNull("models")) settings=true;
        render();
        JSONObject event=state.optJSONObject("event");
        if (event==null) return;
        if (event.has("login")) {
            try {
                app.startActivity(new android.content.Intent(android.content.Intent.ACTION_VIEW, android.net.Uri.parse(event.optString("login"))));
            } catch (android.content.ActivityNotFoundException e) {
                update(call("cancel"));
                app.toast(text("Login failed"));
            }
        } else if (event.has("toast")) app.toast(event.optString("toast"));
        else if (event.has("entries")) archive(event);
        else if (event.has("folder")) folder(event,0);
    }

    private void input(String label,String initial,String action,java.util.function.Consumer<String> done) {
        LinearLayout form=app.column();
        EditText field=app.field(form,text(label),initial,InputType.TYPE_CLASS_TEXT);
        field.selectAll();
        new AlertDialog.Builder(app).setView(form).setNegativeButton(text("Cancel"),null)
            .setPositiveButton(text(action),(d,i) -> {
                if (app.currentAssistant(this)) done.accept(value(field));
            }).show();
    }

    private void chatPicker() {
        JSONArray chats=state.optJSONArray("chats");
        String[] choices=new String[chats.length()+5];
        choices[0]=text("New chat");
        choices[1]=text("Rename");
        choices[2]=text("Save a copy");
        choices[3]=text("Saved chats");
        choices[4]=text("Clear chat");
        for (int i=0;i<chats.length();i++) choices[i+5]=chats.optString(i);
        new AlertDialog.Builder(app).setItems(choices,(d,i) -> {
            if (!app.currentAssistant(this)) return;
            switch(i) {
                case 0: answer=false; update(call("new")); break;
                case 1: input("Chat name",chats.optString(state.optInt("current")),"Rename",
                    name -> update(call("rename","title",name))); break;
                case 2: confirm("Save a copy",text("The encrypted copy includes sent files and shared command output."),
                    () -> update(call("save"))); break;
                case 3: update(call("archive")); break;
                case 4: confirm("Clear chat",text("Clear chat"),() -> { answer=false; update(call("clear")); }); break;
                default: update(call("switch","index",i-5));
            }
        }).show();
    }

    private void archive(JSONObject event) {
        JSONArray entries=event.optJSONArray("entries");
        if (event.optBoolean("unreadable")) app.toast("Some saved chats could not be opened.");
        java.text.DateFormat format=java.text.DateFormat.getDateTimeInstance();
        String[] choices=new String[entries.length()+1];
        choices[0]=text("Search chats and messages");
        for (int i=0;i<entries.length();i++) {
            JSONObject entry=entries.optJSONObject(i);
            choices[i+1]=entry.optString("title")+"\n"+format.format(new java.util.Date(entry.optLong("saved_at")));
        }
        new AlertDialog.Builder(app).setTitle(text(entries.length()==0 ? "No saved chats for this terminal." : "Saved chats"))
            .setItems(choices,(d,i) -> {
                if (!app.currentAssistant(this)) return;
                if (i==0) {
                    input("Search chats and messages","","Search",query -> update(call("archive","query",query)));
                    return;
                }
                String id=entries.optJSONObject(i-1).optString("id");
                new AlertDialog.Builder(app).setTitle(choices[i]).setMessage(text("Your next message will include this saved conversation."))
                    .setNegativeButton(text("Cancel"),null)
                    .setPositiveButton(text("Open"),(dialog,w) -> {
                        if (app.currentAssistant(this)) update(call("restore","saved",id));
                    })
                    .setNeutralButton(text("Delete"),(dialog,w) -> confirm("Delete",text("Delete this saved copy? Open chats will stay in memory."),
                        () -> update(call("delete","saved",id)))).show();
            }).show();
    }

    private void attach(String path) {
        confirm("Read file for review",path,() -> update(call("attach","path",path)));
    }

    private void folder(JSONObject event,int page) {
        String path=event.optString("folder");
        JSONArray items=event.optJSONArray("items");
        java.util.ArrayList<String> labels=new java.util.ArrayList<>();
        java.util.ArrayList<Runnable> actions=new java.util.ArrayList<>();
        if (!event.isNull("parent")) {
            labels.add(text("Parent folder"));
            actions.add(() -> update(call("browse","path",event.optString("parent"))));
        }
        labels.add(text("Refresh"));
        actions.add(() -> update(call("browse","path",path)));
        StringBuilder names=new StringBuilder(text("Server folder")+": "+path+" ("+(page+1)+"/"+Math.max(1,(items.length()+11)/12)+")");
        labels.add(text("Add this page to message"));
        actions.add(() -> update(call("draftPage","draft",value(draft)+"\n"+names)));
        if (page>0) {
            labels.add(text("Previous page"));
            actions.add(() -> folder(event,page-1));
        }
        for (int i=page*12;i<Math.min(items.length(),(page+1)*12);i++) {
            JSONObject item=items.optJSONObject(i);
            String name=item.optString("name");
            String full=path+(path.endsWith("/")?"":"/")+name;
            boolean dir=item.optBoolean("dir");
            String label=name+(dir?"/":"");
            names.append('\n').append(label);
            labels.add(label);
            actions.add(() -> {
                if (dir) update(call("browse","path",full));
                else attach(full);
            });
        }
        if ((page+1)*12<items.length()) {
            labels.add(text("Next page"));
            actions.add(() -> folder(event,page+1));
        }
        new AlertDialog.Builder(app).setTitle(path).setItems(labels.toArray(new String[0]),(d,i) -> {
            if (app.currentAssistant(this)) actions.get(i).run();
        }).setNegativeButton(text("Close"),null).show();
    }

    private void serverFiles(LinearLayout list) {
        if (!state.isNull("readFile")) {
            String path=fieldValue(state,"readFile");
            list.addView(button("Read file for review",false,() -> attach(path)));
        }
        if (!state.isNull("directory")) {
            String path=fieldValue(state,"directory");
            list.addView(button("Review server folder",false,() -> confirm("Review server folder",path,
                () -> update(call("browse","path",path)))));
        }
        JSONArray edits=state.optJSONArray("edits");
        for(int i=0;i<edits.length();i++) {
            int index=i;
            JSONObject edit=edits.optJSONObject(i);
            String path=edit.optString("path"), preview=edit.optString("preview");
            message(list,path,preview,false);
            list.addView(button("Apply file edit",true,() -> confirm("Apply file edit",path+"\n"+preview,
                () -> update(call("apply","index",index,"path",path)))));
            list.addView(button("Discard edit",false,() -> update(call("discard","index",index,"path",path))));
        }
        JSONArray undo=state.optJSONArray("undo");
        for(int i=0;i<undo.length();i++) {
            int index=i;
            String path=undo.optString(i);
            list.addView(app.button(text("Undo file edit")+": "+path,() -> confirm("Undo file edit",path,
                () -> update(call("undo","index",index,"path",path)))));
        }
    }

    private void attachments(LinearLayout list) {
        JSONArray files=state.optJSONArray("files");
        for(int i=0;i<files.length();i++) {
            int index=i;
            JSONObject file=files.optJSONObject(i);
            String path=file.optString("path");
            message(list,text("File")+" "+(i+1)+": "+path,file.optString("text"),true);
            list.addView(button("Remove",false,() -> update(call("detach","index",index,"path",path))));
        }
    }

    private void confirm(String action, String message, Runnable approved) {
        new AlertDialog.Builder(app).setTitle(text(action)).setMessage(message)
            .setNegativeButton(text("Cancel"),null)
            .setPositiveButton(text(action),(d,i) -> {
                if (app.currentAssistant(this)) approved.run();
            }).show();
    }

    private void configure(String action) {
        JSONObject next = call(action,"provider",provider,"base",value(base),"model",value(model),"key",value(key));
        if (next.has("error")) { app.toast(next.optString("error")); return; }
        settings = action.equals("models");
        update(next);
    }

    private void modelSettings(LinearLayout list, boolean pending) {
        provider = state.optInt("provider");
        JSONObject entry = providers.optJSONObject(provider);
        list.addView(app.label(text("Model provider"),14,MUTED));
        Button chooser = app.button(entry.optString("name"),() -> {
            String[] names = new String[providers.length()];
            for(int i=0;i<names.length;i++) names[i]=providers.optJSONObject(i).optString("name");
            new AlertDialog.Builder(app).setSingleChoiceItems(names,provider,(dialog,which) -> {
                dialog.dismiss();
                if (which == provider || !app.currentAssistant(this)) return;
                Runnable change = () -> update(call("configure","provider",which,
                    "base",providers.optJSONObject(which).optString("base"),"key","","model",""));
                if (state.optJSONArray("history").length()>0 || state.optJSONArray("chats").length()>1)
                    confirm("Model provider",text("Changing the provider or API key clears open chats."),change);
                else change.run();
            }).show();
        });
        app.style.action(chooser,INPUT);
        chooser.setEnabled(!pending);
        list.addView(chooser);
        base = key = null;
        if (entry.optBoolean("configurable")) {
            base = app.field(list,text("API base URL"),fieldValue(state,"base"),InputType.TYPE_CLASS_TEXT|InputType.TYPE_TEXT_VARIATION_URI);
            key = app.field(list,text(entry.optBoolean("key") ? "API key" : "API key (optional)"),"",MainActivity.PASSWORD);
            key.setImportantForAutofill(View.IMPORTANT_FOR_AUTOFILL_NO);
            key.setImeOptions(android.view.inputmethod.EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING);
            if (state.optBoolean("hasKey")) key.setHint("••••••••");
            base.setEnabled(!pending);
            key.setEnabled(!pending);
        }
        model = app.field(list,text("Model"),fieldValue(state,"model"),InputType.TYPE_CLASS_TEXT|InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
        model.setEnabled(!pending);
        for (EditText field : new EditText[]{base,key,model}) {
            if (field!=null) field.setBackground(app.style.shape(INPUT,18));
        }
        if (pending) return;
        list.addView(button("Disable assistant",false,() -> update(call("disable"))));
        list.addView(app.label(text("Changing the provider or API key clears open chats."),12,MUTED));
        if (entry.optBoolean("subscription")) {
            if (state.optBoolean("hasKey")) {
                list.addView(button("Log out",false,() -> update(call("logout"))));
            } else {
                if (!entry.isNull("loginField")) {
                    key = app.field(list,text(entry.optString("loginField")),"",MainActivity.PASSWORD);
                    key.setBackground(app.style.shape(INPUT,18));
                    key.setImportantForAutofill(View.IMPORTANT_FOR_AUTOFILL_NO);
                    key.setImeOptions(android.view.inputmethod.EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING);
                }
                list.addView(button("Log in",true,() -> update(call("login","input",value(key),"model",value(model)))));
                return;
            }
        }
        list.addView(button("Load model list",false,() -> configure("models")));
        JSONArray models = state.optJSONArray("models");
        if (models != null) {
            LinearLayout options = app.column();
            Runnable filter = () -> {
                options.removeAllViews();
                String match = value(model).trim();
                for(int i=0;i<models.length() && options.getChildCount()<20;i++) {
                    String name=models.optString(i);
                    if (name.contains(match)) options.addView(app.button(name,() -> {
                        model.setText(name);
                        options.removeAllViews();
                    }));
                }
                if(options.getChildCount()==0) options.addView(app.label(text("No matching model. Edit the Model field."),13,MUTED));
            };
            model.addTextChangedListener(new android.text.TextWatcher() {
                public void beforeTextChanged(CharSequence s,int a,int b,int c) {}
                public void onTextChanged(CharSequence s,int a,int b,int c) { filter.run(); }
                public void afterTextChanged(android.text.Editable e) {}
            });
            filter.run();
            list.addView(options);
        }
        list.addView(button("Save",true,() -> configure("configure")));
    }

    private void message(LinearLayout list, String title, String value, boolean user) {
        LinearLayout card = app.column();
        card.setBackground(app.style.shape(user ? ACTIVE : SURFACE,16));
        card.addView(app.label(title,12,user ? GREEN_TEXT : MUTED));
        TextView body = app.label(value,14,TEXT);
        body.setTextIsSelectable(true);
        card.addView(body);
        LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(-1,-2);
        lp.setMargins(user ? app.dp(16):0,app.dp(8),user ? 0:app.dp(16),0);
        list.addView(card,lp);
    }

    private void addContext() {
        String[] options=local ? new String[]{text("Add recent terminal output"),text("Add terminal selection")}
            : new String[]{text("Add recent terminal output"),text("Add terminal selection"),text("Browse server files"),text("Read via SFTP")};
        new AlertDialog.Builder(app).setItems(options,(dialog,i) -> {
            if (!app.currentAssistant(this)) return;
            if (i<2) update(call(i==0 ? "output" : "selection","draft",value(draft)));
            else if (i==2) update(call("browse"));
            else input("Absolute path on server","","Read file for review",this::attach);
        }).show();
    }

    private void send(boolean more) {
        JSONObject next=call("preview","continuing",more,"draft",more ? null : value(draft));
        if(next.has("error")) { app.toast(next.optString("error")); return; }
        if(!next.has("ticket")) return;
        review=next;
        continuing=more;
        render();
    }

    boolean back() {
        if(review!=null) review=null;
        else if(diagnostics) diagnostics=false;
        else if(settings) settings=false;
        else if(answer && state.optJSONObject("live")==null) answer=false;
        else return false;
        update(call("state"));
        return true;
    }

    private void reviewRequest() {
        view.addView(app.style.text(text("Review request"),20,TEXT,800));
        LinearLayout list=app.column();
        TextView content=app.label(review.optString("message"),14,TEXT);
        content.setTextIsSelectable(true);
        list.addView(content);
        view.addView(app.scroll(list),new LinearLayout.LayoutParams(-1,0,1));
        view.addView(app.label(text("Check the text for private data before sending."),13,MUTED));
        LinearLayout actions=new LinearLayout(app);
        actions.addView(button("Back",false,this::back));
        boolean setup=fieldValue(state,"model").isEmpty() ||
            providers.optJSONObject(state.optInt("provider")).optBoolean("subscription") && !state.optBoolean("hasKey");
        actions.addView(button(setup ? "Show model settings" : "Send message",true,() -> {
            String ticket=review.optString("ticket");
            review=null;
            if(setup) {
                settings=true;
                update(call("state"));
            } else {
                answer=true;
                JSONObject next=call(continuing ? "continue" : "send","ticket",ticket);
                if(next.has("error")) { app.toast(next.optString("error")); next=call("state"); }
                update(next);
            }
        }),new LinearLayout.LayoutParams(0,-2,1));
        view.addView(actions);
    }

    private LinearLayout card(String title, int color) {
        LinearLayout card=app.column();
        int pad=app.dp(10);
        card.setPadding(pad,pad,pad,pad);
        card.setBackground(app.style.shape(color,22));
        card.addView(app.style.text(text(title),18,TEXT,800));
        return card;
    }

    private void task(LinearLayout list, boolean busy) {
        if(state.optJSONArray("history").length()>0) {
            list.addView(button("Previous request",false,() -> { answer=true; render(); }));
        }
        LinearLayout choices=card("Task",ACTIVE);
        for(int i=0;i<presets.length();i++) {
            JSONArray preset=presets.optJSONArray(i);
            Button item=button(preset.optString(0),false,() -> {
                if(draft!=null) {
                    draft.setText(text(preset.optString(1)));
                    draft.setSelection(draft.length());
                    draft.requestFocus();
                }
            });
            item.setEnabled(!busy);
            choices.addView(item);
        }
        list.addView(choices);
        LinearLayout data=card(local ? "Connection" : "Server data",SURFACE);
        if(local) {
            data.addView(app.label(text("Connect to a Linux server over SSH to collect a summary. You can ask a question without a connection."),14,MUTED));
            if(id.isEmpty()) data.addView(button("Hosts",false,() -> app.page("vault")));
        } else {
            if(!busy) data.addView(button("Collect summary",false,() -> update(call("collect"))));
            JSONArray rows=state.optJSONArray("summary"), selected=state.optJSONArray("selected");
            for(int i=0;i<sources.length();i++) {
                int index=i;
                String value=rows.optString(i);
                android.widget.Switch toggle=new android.widget.Switch(app);
                toggle.setChecked(selected.optBoolean(i));
                toggle.setText(text(sources.optString(i))+"\n"+(value.isEmpty() ? text(i==3 ? "Counts only" : i==4 ? "Technologies only" : "No data") : value));
                toggle.setTextColor(TEXT);
                toggle.setTextSize(13);
                toggle.setMinimumHeight(app.dp(48));
                toggle.setEnabled(!busy && !value.isEmpty());
                toggle.setOnClickListener(v -> update(call("source","index",index)));
                data.addView(toggle);
            }
        }
        LinearLayout.LayoutParams lp=new LinearLayout.LayoutParams(-1,-2);
        lp.topMargin=app.dp(8);
        list.addView(data,lp);
        if(!id.isEmpty() && !busy) {
            LinearLayout modes=new LinearLayout(app);
            boolean commands=state.optBoolean("commands");
            modes.addView(button("Diagnostics",!commands,() -> {
                diagnostics=!local;
                JSONObject next=call("purpose","commands",false);
                if(diagnostics && !next.has("error")) {
                    JSONArray rows=next.optJSONArray("summary");
                    boolean empty=true;
                    for(int i=0;i<rows.length();i++) if(!rows.optString(i).isEmpty()) empty=false;
                    if(empty) next=call("collect");
                }
                update(next);
            }),new LinearLayout.LayoutParams(0,-2,1));
            modes.addView(button("Commands",commands,() -> update(call("purpose","commands",true))),new LinearLayout.LayoutParams(0,-2,1));
            list.addView(modes);
        }
        if(!busy) attachments(list);
        list.addView(app.label(text("Nothing is sent until you review the request."),13,MUTED));
    }

    private void recovery(LinearLayout list, boolean busy) {
        LinearLayout summary=card("Diagnostics",ACTIVE);
        JSONArray rows=state.optJSONArray("summary"), selected=state.optJSONArray("selected");
        for(int i=0;i<rows.length();i++) {
            if(selected.optBoolean(i)) summary.addView(app.label(rows.optString(i),14,TEXT));
        }
        list.addView(summary);
        if(busy) list.addView(app.label(text("Loading…"),14,MUTED));
        else {
            JSONArray steps=state.optJSONArray("recovery");
            if(steps.length()==0) list.addView(app.label(text("No recovery actions available"),14,MUTED));
            for(int i=0;i<steps.length();i++) {
                int index=i;
                JSONObject step=steps.optJSONObject(i);
                String command=step.optString("command");
                message(list,text("Command"),command,false);
                if(!step.isNull("result")) {
                    list.addView(app.label(text(step.optBoolean("result") ? "Status verified" : "Status not confirmed. Refresh the summary."),14,TEXT));
                } else if(!step.optBoolean("current")) {
                    list.addView(app.label(text("Refresh the summary before running this command."),14,MUTED));
                } else {
                    list.addView(button("Review command",false,() -> confirm("Run this command",
                        text("This starts a service or starts or restarts a container. Check the target.")+"\n"+command,
                        () -> update(call("recover","index",index,"command",command)))));
                }
            }
            list.addView(button("Refresh",false,() -> update(call("collect"))));
        }
        list.addView(button("Back to task",false,this::back));
    }

    private void modelRow() {
        LinearLayout row=new LinearLayout(app);
        String modelName=fieldValue(state,"model");
        Button modelChip=button(modelName.isEmpty() ? "Show model settings" : modelName,false,() -> {
            settings=true;
            update(call("state"));
        });
        modelChip.setSingleLine(true);
        modelChip.setEllipsize(android.text.TextUtils.TruncateAt.END);
        row.addView(modelChip,new LinearLayout.LayoutParams(0,-2,1));
        JSONArray options=state.optJSONArray("efforts");
        if(options!=null && options.length()>1) {
            int selected=state.optInt("effort");
            String label=text("Effort")+" · "+options.optString(selected);
            Button chip=button(label,false,() -> {
                String[] labels=new String[options.length()];
                for(int i=0;i<labels.length;i++) labels[i]=options.optString(i);
                new AlertDialog.Builder(app).setTitle(text("Effort")).setSingleChoiceItems(labels,selected,(d,i) -> {
                    d.dismiss();
                    update(call("effort","index",i));
                }).show();
            });
            LinearLayout.LayoutParams slot=new LinearLayout.LayoutParams(-2,-2);
            slot.leftMargin=app.dp(6);
            row.addView(chip,slot);
        }
        view.addView(row);
    }

    private final class Progress {
        private final TextView label,summary,partial;
        private boolean expanded;
        private JSONObject data;

        Progress(LinearLayout list,JSONObject value,boolean streaming) {
            label=app.label("",13,MUTED);
            label.setOnClickListener(v -> { expanded=!expanded; set(data); });
            summary=app.label("",13,MUTED);
            summary.setTextIsSelectable(true);
            list.addView(label);
            list.addView(summary);
            partial=streaming ? app.label("",14,TEXT) : null;
            if(partial!=null) {
                partial.setBackground(app.style.shape(SURFACE,16));
                list.addView(partial);
            }
            set(value);
        }

        void set(JSONObject value) {
            if(data!=null && fieldValue(data,"partial").isEmpty() && !fieldValue(value,"partial").isEmpty()) expanded=false;
            data=value;
            boolean expandable=!fieldValue(data,"summary").isEmpty();
            String title=fieldValue(data,"label");
            if(!data.isNull("effort")) title+=(title.isEmpty() ? "" : " · ")+text("Effort")+": "+fieldValue(data,"effort");
            label.setText((expandable ? (expanded ? "⌄  " : "›  ") : "")+title);
            label.setClickable(expandable);
            label.setVisibility(title.isEmpty() ? View.GONE : View.VISIBLE);
            summary.setMaxLines(expanded ? Integer.MAX_VALUE : 3);
            summary.setEllipsize(expanded ? null : android.text.TextUtils.TruncateAt.END);
            summary.setText(fieldValue(data,expanded ? "summary" : "preview"));
            summary.setVisibility(summary.length()==0 ? View.GONE : View.VISIBLE);
            if(partial!=null) {
                partial.setText(fieldValue(data,"partial"));
                partial.setVisibility(partial.length()==0 ? View.GONE : View.VISIBLE);
            }
        }
    }


    private void transcript(LinearLayout list, boolean busy) {
        JSONArray turns = state.optJSONArray("history");
        for(int i=0;i<turns.length();i++) {
            JSONObject t = turns.optJSONObject(i);
            message(list,text("You"),fieldValue(t,"question"),true);
            JSONObject progress=state.optJSONArray("progress").optJSONObject(i);
            if(progress!=null) new Progress(list,progress,false);
            message(list,text("AI assistant"),fieldValue(t,"answer"),false);
            if (!t.isNull("exit_code")) list.addView(app.label(text("Command exit code")+": "+t.optInt("exit_code"),13,MUTED));
        }
        JSONObject pending=state.optJSONObject("live");
        if(pending!=null) {
            message(list,text("You"),fieldValue(state,"question"),true);
            live=new Progress(list,pending,true);
        }
        if (busy || id.isEmpty()) return;
        if (!local) serverFiles(list);
        if (!state.isNull("output")) {
            String output=fieldValue(state,"output");
            message(list,text("Command output for review"),output.trim().isEmpty()?text("No output"):output,false);
            list.addView(button("Send result and continue",true,() -> send(true)));
        } else if (!state.isNull("command")) {
            String command = fieldValue(state,"command");
            TextView code = app.label(command,14,GREEN_TEXT);
            code.setTypeface(Typeface.MONOSPACE);
            code.setTextIsSelectable(true);
            list.addView(code);
            if (!state.optBoolean("integrated")) {
                list.addView(button("Enable shell integration",false,() ->
                    confirm("Enable shell integration",text(local ? "Return to an empty Android shell prompt. Termian will track command results for this session." : "Return to an empty Bash, Zsh or Fish prompt. Termian will install command tracking for this session."),
                        () -> update(call("integrate","draft",value(draft))))));
            } else if (state.optBoolean("ready")) {
                list.addView(button("Edit command",true,() -> input("Command",command,"Run this command",edited ->
                    confirm("Run this command",edited,() -> update(call("run","original",command,"command",edited))))));
            } else list.addView(app.label(text("Press Enter at an empty shell prompt."),13,MUTED));
        }
    }

    private void render() {
        view.removeAllViews();
        live=null;
        draft=base=key=model=null;
        if(review!=null) { reviewRequest(); return; }
        boolean enabled=state.optBoolean("enabled"), running=state.optBoolean("running"), pending=state.optBoolean("pending");
        boolean busy=running||pending;
        LinearLayout top = new LinearLayout(app);
        top.setGravity(Gravity.CENTER_VERTICAL);
        String title=enabled ? state.optJSONArray("chats").optString(state.optInt("current")) : text("AI assistant");
        TextView name = app.style.text(title,15,TEXT,500);
        name.setSingleLine(true);
        name.setEllipsize(android.text.TextUtils.TruncateAt.END);
        name.setMinimumHeight(app.dp(48));
        name.setGravity(Gravity.CENTER_VERTICAL);
        top.addView(name,new LinearLayout.LayoutParams(0,-2,1));
        if (enabled && !busy && !diagnostics) {
            if (!settings) {
                name.setOnClickListener(v -> chatPicker());
                top.addView(app.style.iconAction("plus",text("New chat"),() -> { answer=false; update(call("new")); }));
            }
            top.addView(button(settings ? "Back" : "API",false,() -> {
                settings=!settings;
                update(call("state"));
            }));
        }
        top.addView(app.style.iconAction("close",text("Close"),app::hideAssistant));
        view.addView(top);
        LinearLayout list = app.column();
        ScrollView scroll = app.scroll(list);
        view.addView(scroll,new LinearLayout.LayoutParams(-1,0,1));
        if (!enabled && !running) {
            list.addView(app.label(text("Review your question before sending. Terminal output is included only if you add it."),14,MUTED));
            list.addView(button("Enable assistant for this session",true,() -> update(call("enable"))));
        } else if (settings) modelSettings(list,pending);
        else if (enabled && diagnostics) recovery(list,busy);
        else if (enabled && answer) {
            transcriptScroll=scroll;
            transcript(list,busy);
            if(!pending) list.addView(button("Back to task",false,this::back));
        } else if (enabled) task(list,busy);
        if (!state.isNull("notice")) list.addView(app.label(fieldValue(state,"notice"),14,ERROR));
        if (pending && !state.optBoolean("writing")) view.addView(button("Cancel request",false,() -> update(call("cancel"))));
        if (running) view.addView(button("Interrupt command",false,() -> update(call("interrupt"))));
        if (enabled && !settings && !answer && !diagnostics) {
            if (!busy) {
                modelRow();
                LinearLayout composer=new LinearLayout(app);
                composer.setGravity(Gravity.BOTTOM);
                if(!id.isEmpty()) composer.addView(app.style.iconAction("plus",text("Add to message"),this::addContext));
                draft=new EditText(app);
                draft.setTextSize(14);
                draft.setHint(text("Message"));
                draft.setHintTextColor(MUTED);
                draft.setTextColor(TEXT);
                draft.setBackground(app.style.shape(INPUT,18));
                draft.setPadding(app.dp(12),app.dp(10),app.dp(12),app.dp(10));
                draft.setMinimumHeight(app.dp(48));
                draft.setSaveEnabled(false);
                draft.setImportantForAutofill(View.IMPORTANT_FOR_AUTOFILL_NO);
                draft.setInputType(InputType.TYPE_CLASS_TEXT|InputType.TYPE_TEXT_FLAG_MULTI_LINE);
                draft.setMaxLines(view.getHeight()<app.dp(260) ? 1 : 4);
                draft.setText(fieldValue(state,"draft"));
                draft.setSelection(draft.length());
                draft.setImeOptions(android.view.inputmethod.EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING
                    |android.view.inputmethod.EditorInfo.IME_FLAG_NO_EXTRACT_UI);
                draft.addTextChangedListener(new android.text.TextWatcher() {
                    public void beforeTextChanged(CharSequence s,int a,int b,int c) {}
                    public void onTextChanged(CharSequence s,int a,int b,int c) {}
                    public void afterTextChanged(android.text.Editable e) {
                        if (app.currentAssistant(MobileAssistant.this)) saveDraft();
                    }
                });
                composer.addView(draft,new LinearLayout.LayoutParams(0,-2,1));
                View send=app.style.iconAction("arrow_right",text("Review request"),ON_ACCENT,48,18,() -> send(false));
                app.style.action(send,GREEN,24);
                LinearLayout.LayoutParams action=new LinearLayout.LayoutParams(app.dp(48),app.dp(48));
                action.leftMargin=app.dp(6);
                composer.addView(send,action);
                view.addView(composer);
            } else list.addView(app.label(text(pending ? "Loading…" : "Command sent. Waiting for the shell."),13,MUTED));
        } else if(answer && !settings) {
            scroll.post(() -> scroll.fullScroll(View.FOCUS_DOWN));
        }
    }
}
