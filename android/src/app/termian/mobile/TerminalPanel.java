package app.termian.mobile;

import static app.termian.mobile.MainActivity.text;
import android.app.AlertDialog;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.text.InputType;
import android.widget.Button;
import android.widget.EditText;
import android.widget.LinearLayout;
import java.util.ArrayList;
import org.json.JSONArray;
import org.json.JSONObject;

final class TerminalPanel {
    private final MainActivity app;
    private final String id;
    private JSONObject data;

    TerminalPanel(MainActivity app,String id) {
        this.app=app;
        this.id=id;
    }

    private JSONObject call(String action,Object... fields) {
        Object[] args=new Object[4+fields.length];
        args[0]="id"; args[1]=id; args[2]="action"; args[3]=action;
        System.arraycopy(fields,0,args,4,fields.length);
        JSONObject result=app.call("panel",args);
        if(result.has("error")) app.toast(result.optString("error"));
        return result;
    }

    void tabs(JSONObject tab) {
        ArrayList<String> names=new ArrayList<>(),actions=new ArrayList<>();
        actions.add("pin"); names.add(text(tab.optBoolean("pinned")?"Unpin":"Pin"));
        actions.add("rename"); names.add(text("Rename"));
        actions.add("left"); names.add(text("Move left"));
        actions.add("right"); names.add(text("Move right"));
        if(!tab.optBoolean("log") && (!tab.has("desktop") || !tab.isNull("host"))) {
            boolean retry=!tab.optBoolean("ready") && !tab.has("desktop");
            names.add(text(retry?"Reconnect":"Duplicate"));
            actions.add(retry?"reconnect":"duplicate");
        }
        names.add(text("Close other tabs")); actions.add("others");
        names.add(text("Close")); actions.add("close");
        new AlertDialog.Builder(app).setTitle(tab.optString("label")).setItems(names.toArray(new String[0]),(d,w) -> {
            String action=actions.get(w);
            Runnable run=() -> app.tabAction(tab,action);
            switch(action) {
                case "close": app.closeTab(id); break;
                case "rename":
                    LinearLayout form=app.column();
                    EditText name=app.field(form,text("Name"),tab.optString("label"),InputType.TYPE_CLASS_TEXT);
                    new AlertDialog.Builder(app).setView(form).setNegativeButton(text("Cancel"),null)
                        .setPositiveButton(text("Rename"),(x,y) -> app.useTab(app.call("tabAction","id",id,"action",action,"title",MainActivity.value(name)))).show();
                    break;
                case "others":
                    new AlertDialog.Builder(app).setMessage(text("Close other tabs?")).setNegativeButton(text("Cancel"),null)
                        .setPositiveButton(text("Close"),(x,y) -> run.run()).show();
                    break;
                case "reconnect": case "duplicate": app.allowNetwork(run); break;
                default: run.run();
            }
        }).show();
    }

    void show() {
        data=call("output");
        if(data.has("error")) return;
        LinearLayout form=app.column();
        form.setPadding(app.dp(12),app.dp(10),app.dp(12),app.dp(12));
        form.addView(app.label("TX   "+data.optLong("sent")+" B     RX   "+data.optLong("received")+" B",14,TermianStyle.TEXT));
        LinearLayout controls=new LinearLayout(app);
        controls.addView(app.button("−",() -> app.zoom(-1)),new LinearLayout.LayoutParams(0,-2,1));
        controls.addView(app.button("100%",() -> app.zoom(0)),new LinearLayout.LayoutParams(0,-2,1));
        controls.addView(app.button("+",() -> app.zoom(1)),new LinearLayout.LayoutParams(0,-2,1));
        form.addView(controls);
        form.addView(app.button(text("Full screen"),() -> { app.showOutput(null); app.terminalFullscreen(); }));
        form.addView(app.button(text("Snippets"),this::snippets));
        form.addView(app.button(text("Commands"),this::history));
        JSONArray slots=data.optJSONArray("quick");
        JSONArray snippets=data.optJSONArray("snippets");
        LinearLayout row=null;
        for(int i=0;i<slots.length();i++) {
            if(i%3==0) {row=new LinearLayout(app);form.addView(row);}
            final int slot=i;
            JSONObject found=null;
            for(int j=0;j<snippets.length();j++) {
                JSONObject s=snippets.optJSONObject(j);
                if(s.optString("id").equals(slots.optString(i))) found=s;
            }
            final JSONObject item=found;
            Button button=app.button(item==null?"+"+(i+1):item.optString("label"),() -> {
                if(item==null) assign(slot);
                else runSnippet(item);
            });
            button.setSingleLine(true);
            button.setOnLongClickListener(v -> {call("quick","slot",slot,"snippet","");reload();return true;});
            row.addView(button,new LinearLayout.LayoutParams(0,-2,1));
        }
        if(!data.optBoolean("tcp")) {
            if(!data.optBoolean("integration")) form.addView(app.button(text("Enable shell integration"),() ->
                new AlertDialog.Builder(app).setMessage(text("Return to an empty shell prompt before enabling command tracking."))
                    .setNegativeButton(text("Cancel"),null).setPositiveButton(text("Enable shell integration"),(d,w) -> {
                        call("integrate"); app.showOutput(null);
                    }).show()));
            else {
                if(data.optInt("outputs")>0) {
                    form.addView(app.label(text("Copy output"),14,TermianStyle.TEXT));
                    LinearLayout counts=new LinearLayout(app);
                    for(int n:new int[]{1,3,5,10}) if(n<=data.optInt("outputs")) counts.addView(app.button(""+n,() -> {
                        String value=call("copy","count",n).optString("text");
                        if(!value.isEmpty()) app.getSystemService(ClipboardManager.class).setPrimaryClip(ClipData.newPlainText(text("Output"),value));
                    }));
                    form.addView(counts);
                }
                boolean recording=data.optBoolean("recording"), replaying=data.optBoolean("replaying");
                if(replaying) form.addView(app.button(text("Stop input replay"),() -> {call("cancel");app.showOutput(null);}));
                else {
                    form.addView(app.button(text(recording?"Stop recording":"Record commands"),() -> {
                        call(recording?"stop":"record");app.showOutput(null);
                    }));
                    if(!recording) form.addView(app.button(text("Replay commands"),this::replay));
                }
            }
        }
        LinearLayout panel=app.column();
        panel.setBackgroundColor(TermianStyle.SIDEBAR);
        LinearLayout heading=new LinearLayout(app);
        heading.setGravity(android.view.Gravity.CENTER_VERTICAL);
        heading.addView(app.label(text("Output"),16,TermianStyle.TEXT),new LinearLayout.LayoutParams(0,-2,1));
        heading.addView(app.style.iconAction("close",text("Close"),() -> app.showOutput(null)));
        panel.addView(heading);
        panel.addView(app.scroll(form),new LinearLayout.LayoutParams(-1,0,1));
        app.showOutput(panel);
    }

    private void replay() {
        JSONArray commands=call("load").optJSONArray("commands");
        if(commands==null || commands.length()==0) { app.toast("No commands recorded.");return; }
        StringBuilder preview=new StringBuilder();
        for(int i=0;i<commands.length();i++) preview.append(commands.optString(i)).append('\n');
        new AlertDialog.Builder(app).setTitle(text("Replay commands")).setMessage(preview)
            .setNegativeButton(text("Cancel"),null).setPositiveButton(text("Run"),(d,w) -> {
                call("play","commands",commands);app.showOutput(null);
            }).show();
    }

    private void reload() { show(); }

    private void assign(int slot) {
        JSONArray snippets=data.optJSONArray("snippets");
        String[] names=new String[snippets.length()];
        for(int i=0;i<names.length;i++) names[i]=snippets.optJSONObject(i).optString("label");
        new AlertDialog.Builder(app).setTitle(text("Snippets")).setItems(names,(d,i) -> {
            call("quick","slot",slot,"snippet",snippets.optJSONObject(i).optString("id"));
            reload();
        }).show();
    }

    private void runSnippet(JSONObject snippet) {
        new AlertDialog.Builder(app).setTitle(text("Run snippet?")).setMessage(snippet.optString("script"))
            .setNegativeButton(text("Cancel"),null).setPositiveButton(text("Run"),(d,i) -> {
                app.showOutput(null);app.runSnippet(snippet);
            }).show();
    }

    private void snippets() {
        JSONArray snippets=data.optJSONArray("snippets");
        String[] names=new String[snippets.length()];
        for(int i=0;i<names.length;i++) names[i]=snippets.optJSONObject(i).optString("label");
        new AlertDialog.Builder(app).setTitle(text("Snippets")).setItems(names,(d,i) -> runSnippet(snippets.optJSONObject(i))).show();
    }

    private void history() {
        JSONArray commands=data.optJSONArray("commands");
        String[] labels=new String[commands.length()];
        for(int i=0;i<labels.length;i++) labels[i]=commands.optString(i);
        new AlertDialog.Builder(app).setTitle(text("Commands")).setItems(labels,(d,i) -> {
            app.showOutput(null);
            app.pasteText(labels[i]);
        }).show();
    }
}
