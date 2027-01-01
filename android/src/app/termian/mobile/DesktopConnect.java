package app.termian.mobile;

import static app.termian.mobile.MainActivity.text;
import static app.termian.mobile.MainActivity.value;
import android.app.AlertDialog;
import android.text.InputType;
import android.widget.CheckBox;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.Spinner;
import org.json.JSONObject;

final class DesktopConnect {
    private final MainActivity app;
    private final MobileVault vault;

    DesktopConnect(MainActivity app, MobileVault vault) {
        this.app=app;
        this.vault=vault;
    }

    void quick(String query) {
        String[] protocols={"SSH","RDP","VNC","TCP","Telnet",text("Import RDP file")};
        new AlertDialog.Builder(app).setTitle(text("Quick Connect")).setItems(protocols,(d,i) -> {
            if(i==5) app.importRdp();
            else show(null,protocols[i],query);
        }).show();
    }

    void connect(JSONObject host) {
        app.allowNetwork(() -> {
            JSONObject result=app.call("connect","id",host.optString("id"));
            if(result.optBoolean("credentials")) show(host,host.optString("protocol"),"");
            else app.useTab(result);
        });
    }

    void show(JSONObject host,String protocol,String query) {
        show(host,protocol,query,new JSONObject());
    }

    void show(JSONObject host,String protocol,String query,JSONObject profile) {
        boolean rdp=protocol.equals("RDP"), vnc=protocol.equals("VNC"), ssh=protocol.equals("SSH");
        boolean quick=host==null;
        LinearLayout form=app.column();
        form.setPadding(app.dp(16),app.dp(8),app.dp(16),app.dp(12));
        EditText address=null, port=null, user=null, password=null, domain=null, size=null, gateway=null, gatewayUser=null,
            gatewayDomain=null, gatewayPassword=null, program=null, arguments=null, directory=null, entra=null;
        Spinner audio=null, transport=null, monitors=null;
        CheckBox clipboard=null, relative=null, detect=null;
        if(quick) {
            address=field(form,ssh ? "user@host:port" : "Address",query);
            if(!ssh) port=app.field(form,text("Port"),rdp?profile.optString("port","3389"):vnc?"5900":"23",InputType.TYPE_CLASS_NUMBER);
        } else {
            form.addView(app.label(host.optString("address")+":"+host.optInt("port"),15,TermianStyle.TEXT));
        }
        if(rdp || vnc) {
            user=field(form,"Username",quick ? profile.optString("user") : MainActivity.fieldValue(host,"user"));
            if(rdp && quick) domain=field(form,"Domain",profile.optString("domain"));
            password=app.field(form,text("Password"),"",MainActivity.PASSWORD);
            if(!quick) password.setHint(text("Leave blank to keep the current password"));
            if(vnc && quick) transport=vault.spinner(form,text("Security"),new String[]{"TLS","VeNCrypt",text("Unencrypted")});
            clipboard=app.check(form,text("Clipboard"));
            clipboard.setChecked(profile.optBoolean("clipboard",rdp));
        }
        if(rdp) {
            size=field(form,"Resolution",quick ? profile.optString("size","Auto") : MainActivity.fieldValue(host,"resolution"));
            size.setHint("1920x1080");
            monitors=vault.spinner(form,text("Monitors"),new String[]{"1","2","3","4"});
            audio=vault.spinner(form,text("Audio"),new String[]{text("Disabled"),text("Play on this device"),text("Play on remote computer")});
            relative=app.check(form,text("Relative mouse"));
            monitors.setSelection(profile.optInt("monitors",1)-1);
            String output=profile.optString("audio");
            audio.setSelection(output.equals("Client")?1:output.equals("Server")?2:0);
            relative.setChecked(profile.optBoolean("relative"));
            gateway=field(form,"RD Gateway",profile.optString("gateway"));
            detect=app.check(form,text("Bypass gateway for local addresses"));
            detect.setChecked(profile.optBoolean("detect"));
            gatewayUser=field(form,"RD Gateway username",profile.optString("gatewayUser"));
            gatewayDomain=field(form,"RD Gateway domain",profile.optString("gatewayDomain"));
            gatewayPassword=app.field(form,text("RD Gateway password"),"",MainActivity.PASSWORD);
            entra=field(form,"Entra client ID","");
            program=field(form,"RemoteApp program",profile.optString("program"));
            arguments=field(form,"Arguments",profile.optString("arguments"));
            directory=field(form,"Working directory",profile.optString("directory"));
        }
        final EditText a=address,p=port,u=user,pw=password,dm=domain,sz=size,gw=gateway,gu=gatewayUser,
            gd=gatewayDomain,gp=gatewayPassword,pr=program,ar=arguments,dir=directory,client=entra;
        final CheckBox cb=clipboard,rel=relative,dt=detect;
        final Spinner sound=audio,mode=transport,count=monitors;
        AlertDialog dialog=new AlertDialog.Builder(app).setTitle(protocol+" · "+(quick ? text("Quick Connect") : host.optString("label")))
            .setView(app.scroll(form)).setNegativeButton(text("Cancel"),null).setPositiveButton(text("Connect"),null).show();
        java.util.function.Function<Boolean,JSONObject> request=save -> app.call(save ? "exportRdp" :
                quick ? "quickConnect":"connect","id",quick?"":host.optString("id"),
                "protocol",protocol,"address",read(a),"value",read(a),"port",read(p),"user",read(u),
                "password",save?"":read(pw),"domain",read(dm),"size",read(sz),"monitors",count==null?1:1+count.getSelectedItemPosition(),
                "clipboard",cb!=null && cb.isChecked(),"relative",rel!=null && rel.isChecked(),
                "audio",sound==null?"":new String[]{"Disabled","Client","Server"}[sound.getSelectedItemPosition()],
                "transport",mode==null?"":new String[]{"Tls","VeNCrypt","Unencrypted"}[mode.getSelectedItemPosition()],
                "gateway",read(gw),"detect",dt!=null && dt.isChecked(),"gatewayUser",read(gu),"gatewayDomain",read(gd),
                "gatewayPassword",save?"":read(gp),
                "program",read(pr),"arguments",read(ar),"directory",read(dir),"entra",read(client));
        if(quick && rdp) form.addView(app.button(text("Export RDP file"),() -> {
            if(app.privacyLocked()) return;
            JSONObject result=request.apply(true);
            if(result.has("error")) app.toast(result.optString("error"));
            else app.exportRdp(result.optString("data"));
        }));
        dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(v -> app.allowNetwork(() -> {
            if(!dialog.isShowing() || app.privacyLocked()) return;
            JSONObject result=request.apply(false);
            if(result.optBoolean("credentials")) {
                app.toast(result.optBoolean("needsUser") ? "Enter the Windows username." : "Enter a password.");
            } else if(result.has("error")) app.toast(result.optString("error"));
            else {
                dialog.dismiss();
                app.useTab(result);
            }
        }));
    }

    private EditText field(LinearLayout form,String label,String initial) {
        return app.field(form,text(label),initial,InputType.TYPE_CLASS_TEXT|InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
    }

    private static String read(EditText input) {
        return input==null?"":value(input);
    }
}
