package app.termian.mobile;

import static app.termian.mobile.MainActivity.text;
import android.app.Activity;
import android.app.AlertDialog;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Intent;
import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.graphics.Paint;
import android.graphics.RectF;
import android.net.Uri;
import android.text.InputType;
import android.view.Gravity;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.ScaleGestureDetector;
import android.view.View;
import android.view.inputmethod.BaseInputConnection;
import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.InputConnection;
import android.view.inputmethod.InputMethodManager;
import android.widget.Button;
import android.widget.FrameLayout;
import android.widget.HorizontalScrollView;
import android.widget.LinearLayout;
import android.widget.TextView;
import java.io.InputStream;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.util.ArrayList;
import org.json.JSONArray;
import org.json.JSONObject;

final class MobileDesktop {
    private static native boolean frame(long id,int width,int[] pixels);
    private static final int UPLOAD=301, SHARE=302, SAVE_FOLDER=303;
    private final MainActivity app;
    private final String id;
    private final boolean rdp, clipboard, auto, saved, relative;
    final LinearLayout view;
    private final Surface surface;
    private final TextView status;
    private final HorizontalScrollView keyboard;
    private final FrameLayout caps;
    private final Button direct;
    private JSONObject state=new JSONObject();
    private AlertDialog certificate;
    private boolean touch, fullscreen, picking;
    private String lights="";

    MobileDesktop(MainActivity app,JSONObject tab) {
        this.app=app;
        id=tab.optString("id");
        rdp="RDP".equals(tab.optString("desktop"));
        saved=!tab.isNull("host");
        clipboard=tab.optBoolean("clipboard");
        auto=tab.optBoolean("auto");
        relative=tab.optBoolean("relative");
        view=app.column();
        view.setBackgroundColor(TermianStyle.BAR);
        LinearLayout row=new LinearLayout(app);
        row.setGravity(Gravity.CENTER_VERTICAL);
        row.addView(app.style.iconAction("dots",text("Actions"),this::menu));
        status=app.label(text(tab.optString("status")),13,TermianStyle.TEXT);
        status.setMaxLines(2);
        status.setOnClickListener(v -> menu());
        row.addView(status,new LinearLayout.LayoutParams(0,-2,1));
        row.addView(app.style.iconAction("terminal",text("Keyboard"),this::toggleKeys));
        row.addView(app.style.iconAction("close",text("Disconnect"),() -> app.closeTab(id)));
        view.addView(row,new LinearLayout.LayoutParams(-1,app.dp(46)));
        surface=new Surface();
        view.addView(surface,new LinearLayout.LayoutParams(-1,0,1));
        keyboard=new HorizontalScrollView(app);
        caps=new FrameLayout(app);
        keyboard.addView(caps);
        keyboard.setVisibility(View.GONE);
        view.addView(keyboard,new LinearLayout.LayoutParams(-1,app.dp(216)));
        HorizontalScrollView strip=new HorizontalScrollView(app);
        LinearLayout buttons=new LinearLayout(app);
        strip.addView(buttons);
        buttons.addView(app.button(text("Paste text"),() -> paste(false)));
        if(clipboard) buttons.addView(app.button(text("Paste"),() -> paste(true)));
        direct=app.button(text(rdp?"Direct":"Local"),() -> send("direct","enabled",!state.optBoolean("direct",rdp)));
        buttons.addView(direct);
        buttons.addView(app.button("Ctrl+Alt+Del",() -> { send("release"); tap(29); tap(56); tap(0x153); }));
        buttons.addView(app.button("Alt+Tab",() -> { send("release"); tap(56); tap(15); }));
        buttons.addView(app.button(text("Full screen"),this::fullscreen));
        buttons.addView(app.button(text("Fit to window"),surface::fit));
        view.addView(strip,new LinearLayout.LayoutParams(-1,app.dp(48)));
        send("redraw");
    }

    private JSONObject send(String action,Object... fields) {
        if(app.privacyLocked()) return new JSONObject();
        Object[] args=new Object[fields.length+4];
        args[0]="id"; args[1]=id; args[2]="action"; args[3]=action;
        System.arraycopy(fields,0,args,4,fields.length);
        JSONObject result=app.call("desktop",args);
        if(result.has("error") && !action.equals("release")) app.toast(result.optString("error"));
        return result;
    }

    private void fullscreen() {
        fullscreen=!fullscreen;
        app.desktopFullscreen(fullscreen);
    }

    void leave() {
        send("release");
        if(fullscreen) fullscreen();
        if(certificate!=null) certificate.dismiss();
    }

    boolean back() {
        if(keyboard.getVisibility()==View.VISIBLE) toggleKeys();
        else if(fullscreen) fullscreen();
        else return false;
        return true;
    }

    private void tap(int scan) {
        send("tap","scan",scan);
        if(keyboard.getVisibility()==View.VISIBLE) showKeys();
    }

    private void toggleKeys() {
        if(keyboard.getVisibility()==View.VISIBLE) {
            keyboard.setVisibility(View.GONE);
            send("release");
        } else {
            app.getSystemService(InputMethodManager.class).hideSoftInputFromWindow(view.getWindowToken(),0);
            showKeys();
            keyboard.setVisibility(View.VISIBLE);
        }
        surface.requestFocus();
    }

    private void showKeys() {
        JSONArray keys=send("caps").optJSONArray("keys");
        if(keys==null) return;
        caps.removeAllViews();
        for(int i=0;i<keys.length();i++) {
            JSONObject k=keys.optJSONObject(i);
            final int scan=k.optInt("scan");
            Button b=app.button(k.optString("label"),() -> tap(scan));
            b.setTextSize(11);
            b.setSingleLine(true);
            b.setPadding(0,0,0,0);
            if(k.optBoolean("pressed") || k.optBoolean("lit")) app.style.action(b,TermianStyle.GREEN);
            FrameLayout.LayoutParams pos=new FrameLayout.LayoutParams(app.dp(40*(float)k.optDouble("width")-2),app.dp(k.optBoolean("tall")?70:34));
            pos.leftMargin=app.dp(40*(float)k.optDouble("left"));
            pos.topMargin=app.dp(36*k.optInt("row"));
            caps.addView(b,pos);
        }
    }

    private void paste(boolean shared) {
        ClipData clip=app.getSystemService(ClipboardManager.class).getPrimaryClip();
        if(shared && rdp && clip!=null && clip.getItemCount()==1) {
            Uri uri=clip.getItemAt(0).getUri();
            if(uri!=null && "content".equals(uri.getScheme())) {
                new AlertDialog.Builder(app).setTitle(text("Paste file")).setMessage(text("Send the copied file to the remote desktop?"))
                    .setNegativeButton(text("Cancel"),null).setPositiveButton(text("Paste"),(d,w) -> {
                        if(view.isAttachedToWindow()) transfer(uri,"clipboardFile");
                    }).show();
                return;
            }
        }
        CharSequence value=clip==null || clip.getItemCount()==0 ? null : clip.getItemAt(0).getText();
        if(value==null || value.length()==0) { app.toast("Clipboard is empty."); return; }
        send(shared?"clipboard":"pasteText","value",value.toString());
    }

    private void menu() {
        ArrayList<String> options=new ArrayList<>();
        options.add("System keyboard");
        options.add("Full screen");
        options.add("Fit to window");
        if(rdp) {
            options.add(touch?"Mouse":"Touch");
            options.add(state.optBoolean("sharing")?"Stop sharing folder":"Share a folder copy");
            if(state.optBoolean("savedFolder")) options.add("Save folder copy");
            String transfer=state.optString("transfer");
            if(transfer.equals("Ready")) options.add("Paste file");
            if(transfer.equals("Waiting") || transfer.equals("Ready")) options.add("Stop sharing");
            else options.add("Upload file");
        }
        if(state.optBoolean("replaying")) options.add("Stop input replay");
        else if(state.optBoolean("recording")) options.add("Stop recording");
        else {
            options.add("Record desktop input");
            if(state.optInt("recorded")>0) {
                options.add("Replay desktop input");
                options.add("Clear recording");
            }
        }
        new AlertDialog.Builder(app).setTitle(status.getText()).setItems(options.stream().map(MainActivity::text).toArray(String[]::new),(d,w) -> {
            switch(options.get(w)) {
                case "System keyboard":
                    keyboard.setVisibility(View.GONE);
                    surface.requestFocus();
                    app.getSystemService(InputMethodManager.class).showSoftInput(surface,InputMethodManager.SHOW_IMPLICIT);
                    break;
                case "Full screen": fullscreen(); break;
                case "Fit to window": surface.fit(); break;
                case "Touch": case "Mouse": send("release"); touch=!touch; break;
                case "Share a folder copy": pick(true); break;
                case "Save folder copy":
                    if(!picking) {
                        picking=true;
                        app.startActivityForResult(new Intent(Intent.ACTION_OPEN_DOCUMENT_TREE),SAVE_FOLDER);
                    }
                    break;
                case "Upload file": pick(false); break;
                case "Stop sharing": send("stopUpload"); break;
                case "Stop sharing folder": send("unshare"); break;
                case "Paste file": send("pasteFile"); break;
                case "Record desktop input": send("record"); break;
                case "Replay desktop input": send("replay"); break;
                case "Clear recording": send("clear"); break;
                case "Stop input replay": case "Stop recording": send("stop"); break;
            }
        }).show();
    }

    private void pick(boolean folder) {
        if(picking) return;
        Intent intent=folder ? new Intent(Intent.ACTION_OPEN_DOCUMENT_TREE)
            : new Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("*/*");
        picking=true;
        app.startActivityForResult(intent,folder ? SHARE : UPLOAD);
    }

    boolean result(int request,int result,Intent data) {
        if(!picking || (request!=UPLOAD && request!=SHARE && request!=SAVE_FOLDER)) return false;
        picking=false;
        if(result!=Activity.RESULT_OK || data==null || data.getData()==null) return true;
        if(request==SAVE_FOLDER) {
            String path=send("saveFolder").optString("path");
            if(!path.isEmpty()) new Thread(() -> {
                try {
                    new DocumentTree(app.getContentResolver(),data.getData()).exportFrom(Paths.get(path),"Termian");
                    app.runOnUiThread(() -> app.toast("Transfer complete."));
                } catch(Exception e) {app.runOnUiThread(() -> app.toast("Could not save the selected file."));}
            }).start();
        } else transfer(data.getData(),request==SHARE?"share":"upload");
        return true;
    }

    private void transfer(Uri uri,String action) {
        String location=send("staging").optString("path");
        if(location.isEmpty()) return;
        new Thread(() -> {
            try {
                Path root=Paths.get(location);
                Path dir=Files.createTempDirectory(root,"transfer");
                Path item=dir;
                if(action.equals("share")) new DocumentTree(app.getContentResolver(),uri).importInto(dir);
                else {
                    String name="upload";
                    String column=android.provider.OpenableColumns.DISPLAY_NAME;
                    try(android.database.Cursor c=app.getContentResolver().query(uri,new String[]{column},null,null,null)) {
                        if(c!=null && c.moveToFirst() && !c.isNull(0)) name=c.getString(0);
                    }
                    item=dir.resolve(name);
                    if(!dir.equals(item.getParent()) || name.equals(".") || name.equals("..")) throw new java.io.IOException();
                    try(InputStream in=app.getContentResolver().openInputStream(uri)) { Files.copy(in,item); }
                }
                String path=root.relativize(item).toString();
                app.runOnUiThread(() -> {
                    if(view.isAttachedToWindow()) send(action,"value",path);
                });
            } catch(Exception e) { app.runOnUiThread(() -> app.toast("Could not read the selected item.")); }
        }).start();
    }

    private void checkCertificate(JSONObject c) {
        if(c==null || certificate!=null) return;
        boolean self=c.optBoolean("selfSigned");
        String changed=c.isNull("previous")?"":text("The certificate for this host has changed.")+"\n";
        String message=changed+c.optString("endpoint")+"\n"+text(self ?
            "This certificate is self-signed. Verify its SHA-256 fingerprint with the administrator before connecting." :
            "Unknown certificate issuer. Verify the SHA-256 fingerprint with the administrator before connecting.")+
            "\n"+text("Subject")+": "+c.optString("subject")+"\n"+text("Valid from")+": "+c.optString("from")+
            "\n"+text("Valid until")+": "+c.optString("until")+"\nSHA-256\n"+c.optString("fingerprint");
        if(!changed.isEmpty()) message+="\n"+text("Previous SHA-256 fingerprint")+"\n"+c.optString("previous");
        AlertDialog.Builder builder=new AlertDialog.Builder(app).setTitle(text("RDP certificate")).setMessage(message)
            .setOnCancelListener(d -> send("certificate","accept",false))
            .setNegativeButton(text("Reject"),(d,w) -> send("certificate","accept",false))
            .setNeutralButton(text("Once"),(d,w) -> send("certificate","accept",true))
            .setOnDismissListener(d -> certificate=null);
        if(saved && self) builder.setPositiveButton(text("Remember"),(d,w) -> send("certificate","accept",true,"remember",true));
        certificate=builder.show();
    }

    void update(JSONObject next) {
        if(next==null || !id.equals(next.optString("id"))) return;
        state=next;
        checkCertificate(state.optJSONObject("certificate"));
        if(!state.isNull("browser")) {
            Uri url=Uri.parse(state.optString("browser"));
            if("https".equals(url.getScheme()) && "login.microsoftonline.com".equals(url.getHost())) {
                try { app.startActivity(new Intent(Intent.ACTION_VIEW,url)); }
                catch(android.content.ActivityNotFoundException e) { app.toast("Could not open browser."); }
            }
        }
        if(clipboard && !state.isNull("clipboard") && view.hasWindowFocus()) {
            app.getSystemService(ClipboardManager.class).setPrimaryClip(ClipData.newPlainText("Termian",state.optString("clipboard")));
        }
        if(state.optBoolean("paste") && view.hasWindowFocus()) paste(true);
        if(state.optBoolean("clipboardFailed")) app.toast("Clipboard is unavailable.");
        if(state.optBoolean("folderFailed")) app.toast("Could not change folder sharing.");
        JSONArray size=state.optJSONArray("size");
        if(size==null) return;
        int w=size.optInt(0), h=size.optInt(1);
        String label=text(state.optString("status"));
        if(!state.optBoolean("finished") && w>0) {
            label=w+" × "+h;
            if(state.optBoolean("recording")) label+=" · "+text("Recording");
            if(state.optBoolean("replaying")) label+=" · "+text("Replay");
            if(state.optBoolean("sharing")) label+=" · "+text("Shared folder");
            switch(state.optString("transfer")) {
                case "Ready": label+=" · "+text("Paste file"); break;
                case "Failed": label+=" · "+text("Upload failed"); break;
                case "Unavailable": label+=" · "+text("File transfer is unavailable on this RDP server."); break;
            }
        }
        if(!label.contentEquals(status.getText())) status.setText(label);
        String mode=text(state.optBoolean("direct")?"Direct":"Local");
        if(!mode.contentEquals(direct.getText())) direct.setText(mode);
        String current=state.optString("caps")+state.optString("num");
        if(!current.equals(lights) && keyboard.getVisibility()==View.VISIBLE) showKeys();
        lights=current;
        if(state.optBoolean("dirty") && w>0 && h>0) surface.framebuffer(w,h);
    }

    private final class Surface extends View {
        private final Paint paint=new Paint(Paint.FILTER_BITMAP_FLAG);
        private final RectF rect=new RectF();
        private Bitmap bitmap;
        private int[] pixels;
        private float zoom=1, dx,dy, startX,startY, lastX,lastY;
        private boolean multi, dragging, longPress;
        private int buttons;
        private float mouseX=Float.NaN,mouseY=Float.NaN;
        private final Runnable resize=() -> {
            if(auto && isAttachedToWindow() && bitmap!=null) send("resize","width",getWidth(),"height",getHeight());
        };
        private final Runnable hold=() -> {
            longPress=true;
            pointer(startX,startY,4,true,0);
            pointer(startX,startY,4,false,0);
        };
        private final ScaleGestureDetector pinch;

        Surface() {
            super(app);
            setFocusableInTouchMode(true);
            setBackgroundColor(0xff000000);
            pinch=new ScaleGestureDetector(app,new ScaleGestureDetector.SimpleOnScaleGestureListener() {
                @Override public boolean onScale(ScaleGestureDetector d) {
                    zoom=Math.max(1,Math.min(8,zoom*d.getScaleFactor()));
                    position();
                    return true;
                }
            });
            pinch.setQuickScaleEnabled(false);
        }

        void fit() { zoom=1; dx=dy=0; position(); }

        void framebuffer(int w,int h) {
            if(bitmap==null || w!=bitmap.getWidth() || h!=bitmap.getHeight()) {
                pixels=new int[w*h];
                bitmap=Bitmap.createBitmap(w,h,Bitmap.Config.ARGB_8888);
                fit();
                removeCallbacks(resize);
                postDelayed(resize,300);
            }
            if(frame(Long.parseLong(id),w,pixels)) {
                bitmap.setPixels(pixels,0,w,0,0,w,h);
                invalidate();
            }
        }

        @Override protected void onSizeChanged(int w,int h,int oldW,int oldH) {
            position();
            removeCallbacks(resize);
            postDelayed(resize,300);
        }

        private float clamp(float value,float limit) {
            return Math.max(-Math.max(0,limit),Math.min(Math.max(0,limit),value));
        }

        private void position() {
            if(bitmap==null) return;
            float scale=zoom*Math.min((float)getWidth()/bitmap.getWidth(),(float)getHeight()/bitmap.getHeight());
            float w=bitmap.getWidth()*scale, h=bitmap.getHeight()*scale;
            dx=clamp(dx,(w-getWidth())/2); dy=clamp(dy,(h-getHeight())/2);
            float left=(getWidth()-w)/2+dx, top=(getHeight()-h)/2+dy;
            rect.set(left,top,left+w,top+h);
            invalidate();
        }

        @Override protected void onDraw(Canvas c) {
            if(bitmap!=null) c.drawBitmap(bitmap,null,rect,paint);
        }

        @Override protected void onDetachedFromWindow() {
            removeCallbacks(hold);
            removeCallbacks(resize);
            super.onDetachedFromWindow();
        }

        private int x(float value) {
            return Math.min(bitmap.getWidth()-1,Math.max(0,(int)((value-rect.left)*bitmap.getWidth()/rect.width())));
        }

        private int y(float value) {
            return Math.min(bitmap.getHeight()-1,Math.max(0,(int)((value-rect.top)*bitmap.getHeight()/rect.height())));
        }

        private void pointer(float px,float py,int button,boolean down,int wheel) {
            send("pointer","x",x(px),"y",y(py),"button",button,"down",down,"wheel",wheel);
        }

        private boolean mouse(MotionEvent e) {
            if(relative) {
                int action=e.getActionMasked();
                if(action==MotionEvent.ACTION_MOVE || action==MotionEvent.ACTION_HOVER_MOVE) {
                    float mx=e.getAxisValue(MotionEvent.AXIS_RELATIVE_X);
                    float my=e.getAxisValue(MotionEvent.AXIS_RELATIVE_Y);
                    if(mx==0 && my==0 && !Float.isNaN(mouseX)) {
                        mx=e.getX()-mouseX;
                        my=e.getY()-mouseY;
                    }
                    if(mx!=0 || my!=0) send("relative","x",Math.round(mx),"y",Math.round(my));
                }
                mouseX=action==MotionEvent.ACTION_HOVER_EXIT ? Float.NaN : e.getX();
                mouseY=e.getY();
            }
            int held=e.getActionMasked()==MotionEvent.ACTION_CANCEL ? 0 : e.getButtonState();
            for(int bit=1;bit<=4;bit*=2) {
                if(((held^buttons)&bit)!=0) pointer(e.getX(),e.getY(),bit==2?4:bit==4?2:1,(held&bit)!=0,0);
            }
            buttons=held;
            pointer(e.getX(),e.getY(),0,false,Math.round(e.getAxisValue(MotionEvent.AXIS_VSCROLL)*120));
            return true;
        }

        @Override public boolean onGenericMotionEvent(MotionEvent e) {
            return bitmap!=null && mouse(e);
        }

        @Override public boolean onHoverEvent(MotionEvent e) {
            return bitmap!=null && mouse(e);
        }

        @Override public boolean onTouchEvent(MotionEvent e) {
            if(bitmap==null) return true;
            requestFocus();
            if(e.isFromSource(android.view.InputDevice.SOURCE_MOUSE)) return mouse(e);
            int action=e.getActionMasked();
            if(touch) {
                for(int i=0;i<e.getPointerCount();i++) {
                    if(action!=MotionEvent.ACTION_MOVE && action!=MotionEvent.ACTION_CANCEL && i!=e.getActionIndex()) continue;
                    String phase=action==MotionEvent.ACTION_MOVE?"move":action==MotionEvent.ACTION_CANCEL?"cancel":
                        action==MotionEvent.ACTION_DOWN || action==MotionEvent.ACTION_POINTER_DOWN ? "down":"up";
                    send("touch","value",phase,"pointer",e.getPointerId(i),"x",x(e.getX(i)),"y",y(e.getY(i)));
                }
                return true;
            }
            pinch.onTouchEvent(e);
            if(action==MotionEvent.ACTION_DOWN) {
                startX=e.getX(); startY=e.getY();
                longPress=multi=dragging=false;
                postDelayed(hold,android.view.ViewConfiguration.getLongPressTimeout());
            } else if(action==MotionEvent.ACTION_CANCEL) {
                removeCallbacks(hold);
                send("release");
            } else if(e.getPointerCount()>1) {
                removeCallbacks(hold);
                if(dragging) { pointer(e.getX(),e.getY(),1,false,0); dragging=false; }
                float px=(e.getX(0)+e.getX(1))/2,py=(e.getY(0)+e.getY(1))/2;
                if(multi) { dx+=px-lastX; dy+=py-lastY; position(); }
                lastX=px; lastY=py;
                multi=true;
            } else if(!multi && !longPress) {
                if(action==MotionEvent.ACTION_MOVE) {
                    if(!dragging && Math.hypot(e.getX()-startX,e.getY()-startY)>app.dp(6)) {
                        removeCallbacks(hold);
                        dragging=true;
                        pointer(startX,startY,1,true,0);
                    }
                    if(dragging) pointer(e.getX(),e.getY(),0,false,0);
                } else if(action==MotionEvent.ACTION_UP) {
                    removeCallbacks(hold);
                    if(!dragging) pointer(startX,startY,1,true,0);
                    pointer(e.getX(),e.getY(),1,false,0);
                }
            }
            return true;
        }

        @Override public boolean onCheckIsTextEditor() { return true; }

        @Override public InputConnection onCreateInputConnection(EditorInfo out) {
            out.inputType=InputType.TYPE_CLASS_TEXT|InputType.TYPE_TEXT_VARIATION_VISIBLE_PASSWORD|InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS;
            out.imeOptions=EditorInfo.IME_FLAG_NO_EXTRACT_UI|EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING|EditorInfo.IME_ACTION_NONE;
            return new BaseInputConnection(this,false) {
                @Override public boolean commitText(CharSequence chars,int cursor) {
                    if(chars.length()>0) send("text","value",chars.toString());
                    return true;
                }
                @Override public boolean deleteSurroundingText(int before,int after) {
                    for(int i=0;i<Math.min(before,128);i++) tap(14);
                    return true;
                }
                @Override public boolean performEditorAction(int action) { tap(28); return true; }
            };
        }

        @Override public boolean onKeyDown(int code,KeyEvent e) { return key(code,e,true) || super.onKeyDown(code,e); }
        @Override public boolean onKeyUp(int code,KeyEvent e) { return key(code,e,false) || super.onKeyUp(code,e); }

        private boolean key(int code,KeyEvent e,boolean down) {
            if(code==KeyEvent.KEYCODE_ENTER && e.isCtrlPressed() && e.isAltPressed()) {
                if(down && e.getRepeatCount()==0) {send("release"); fullscreen();}
                return true;
            }
            String name;
            switch(code) {
                case KeyEvent.KEYCODE_DPAD_LEFT: name="left"; break;
                case KeyEvent.KEYCODE_DPAD_RIGHT: name="right"; break;
                case KeyEvent.KEYCODE_DPAD_UP: name="up"; break;
                case KeyEvent.KEYCODE_DPAD_DOWN: name="down"; break;
                case KeyEvent.KEYCODE_DEL: name="Backspace"; break;
                case KeyEvent.KEYCODE_FORWARD_DEL: name="Delete"; break;
                case KeyEvent.KEYCODE_ESCAPE: name="esc"; break;
                case KeyEvent.KEYCODE_ENTER: name="return"; break;
                case KeyEvent.KEYCODE_TAB: name="Tab"; break;
                case KeyEvent.KEYCODE_SPACE: name="Space"; break;
                case KeyEvent.KEYCODE_MOVE_HOME: name="Home"; break;
                case KeyEvent.KEYCODE_MOVE_END: name="End"; break;
                case KeyEvent.KEYCODE_PAGE_UP: name="PageUp"; break;
                case KeyEvent.KEYCODE_PAGE_DOWN: name="PageDown"; break;
                default:
                    if(KeyEvent.isModifierKey(code)) name="";
                    else if(code>=KeyEvent.KEYCODE_F1 && code<=KeyEvent.KEYCODE_F12) name="F"+(code-KeyEvent.KEYCODE_F1+1);
                    else if(e.getDisplayLabel()!=0) name=String.valueOf(e.getDisplayLabel());
                    else return false;
            }
            int ch=e.getUnicodeChar();
            String typed=Character.isValidCodePoint(ch) && ch>=32 && !e.isCtrlPressed() && !e.isMetaPressed()
                ? new String(Character.toChars(ch)):null;
            send("key","value",name,"physical",name,"down",down,"text",typed,"ctrl",e.isCtrlPressed(),
                "shift",e.isShiftPressed(),"alt",e.isAltPressed(),"meta",e.isMetaPressed());
            return true;
        }
    }
}
