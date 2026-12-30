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
    private boolean settings, local;
    private int provider;

    MobileAssistant(MainActivity app, String id) {
        this.app = app;
        this.id = id;
        JSONObject initial=call("state");
        providers=app.call("aiProviders").optJSONArray("providers");
        view = app.column();
        view.setBackgroundColor(app.terminalTint(10));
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
        }
    }

    private String value(EditText input) {
        return input == null ? "" : MainActivity.value(input);
    }

    private Button button(String label, boolean primary, Runnable click) {
        Button b = app.button(text(label), click);
        app.style.action(b,primary ? GREEN : app.terminalTint(36));
        return b;
    }

    private void update(JSONObject next) {
        if (next.has("error")) {
            app.toast(next.optString("error"));
            return;
        }
        if (next.has("local")) local=next.optBoolean("local");
        state = next;
        if (!state.optBoolean("enabled")) settings = false;
        else if (fieldValue(state,"model").isEmpty() || state.has("models") && !state.isNull("models")) settings = true;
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
                case 0: update(call("new")); break;
                case 1: input("Chat name",chats.optString(state.optInt("current")),"Rename",
                    name -> update(call("rename","title",name))); break;
                case 2: confirm("Save a copy",text("The encrypted copy includes sent files and shared command output."),
                    () -> update(call("save"))); break;
                case 3: update(call("archive")); break;
                case 4: confirm("Clear chat",text("Clear chat"),() -> update(call("clear"))); break;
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
        app.style.action(chooser,app.terminalTint(26));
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
            if (field!=null) field.setBackground(app.style.shape(app.terminalTint(26),6));
        }
        if (pending) return;
        list.addView(app.label(text("Changing the provider or API key clears open chats."),12,MUTED));
        if (entry.optBoolean("subscription")) {
            if (state.optBoolean("hasKey")) {
                list.addView(button("Log out",false,() -> update(call("logout"))));
            } else {
                if (!entry.isNull("loginField")) {
                    key = app.field(list,text(entry.optString("loginField")),"",MainActivity.PASSWORD);
                    key.setBackground(app.style.shape(app.terminalTint(26),6));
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
        list.addView(button("Disable assistant",false,() -> update(call("disable"))));
    }

    private void message(LinearLayout list, String title, String value, boolean user) {
        LinearLayout card = app.column();
        card.setBackground(app.style.shape(app.terminalTint(user ? 36 : 16),10));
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

    private void send(boolean continuing) {
        String msg=continuing ? fieldValue(state,"output") : fieldValue(call("preview","draft",value(draft)),"message");
        if (!continuing && msg.trim().isEmpty()) return;
        Runnable action=() -> {
            if (app.currentAssistant(this)) update(call(continuing ? "continue" : "send"));
        };
        if (continuing) action.run();
        else confirm("Send message",msg,action);
    }

    private void transcript(LinearLayout list, boolean busy) {
        JSONArray turns = state.optJSONArray("history");
        for(int i=0;i<turns.length();i++) {
            JSONObject t = turns.optJSONObject(i);
            message(list,text("You"),fieldValue(t,"question"),true);
            message(list,text("AI assistant"),fieldValue(t,"answer"),false);
            if (!t.isNull("exit_code")) list.addView(app.label(text("Command exit code")+": "+t.optInt("exit_code"),13,MUTED));
        }
        if (busy) return;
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
                list.addView(button("Run this command",true,() -> confirm("Run this command",command,
                    () -> update(call("run","command",command,"draft",value(draft))))));
            } else list.addView(app.label(text("Press Enter at an empty shell prompt."),13,MUTED));
        }
    }

    private void render() {
        view.removeAllViews();
        draft=base=key=model=null;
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
        if (enabled && !busy) {
            if (!settings) {
                name.setOnClickListener(v -> chatPicker());
                top.addView(app.style.iconAction("plus",text("New chat"),() -> update(call("new"))));
            }
            top.addView(app.style.iconAction("dots",text(settings ? "Hide model settings" : "Show model settings"),() -> {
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
        else if (enabled) transcript(list,busy);
        if (!state.isNull("notice")) list.addView(app.label(fieldValue(state,"notice"),14,ERROR));
        if (pending && !state.optBoolean("writing")) view.addView(button("Cancel request",false,() -> update(call("cancel"))));
        if (running) view.addView(button("Interrupt command",false,() -> update(call("interrupt"))));
        if (enabled && !settings) {
            if (!busy) {
                LinearLayout composer=new LinearLayout(app);
                composer.setGravity(Gravity.BOTTOM);
                composer.addView(app.style.iconAction("plus",text("Add to message"),this::addContext));
                draft=new EditText(app);
                draft.setTextSize(14);
                draft.setHint(text("Message"));
                draft.setHintTextColor(MUTED);
                draft.setTextColor(TEXT);
                draft.setBackground(app.style.shape(app.terminalTint(26),10));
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
                View send=app.style.iconAction("arrow_right",text("Send message"),ON_ACCENT,48,18,() -> send(false));
                app.style.action(send,GREEN,10);
                LinearLayout.LayoutParams action=new LinearLayout.LayoutParams(app.dp(48),app.dp(48));
                action.leftMargin=app.dp(6);
                composer.addView(send,action);
                view.addView(composer);
            } else list.addView(app.label(text(pending ? "Loading…" : "Command sent. Waiting for the shell."),13,MUTED));
            scroll.post(() -> scroll.fullScroll(View.FOCUS_DOWN));
        }
    }
}
