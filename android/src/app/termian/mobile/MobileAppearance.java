package app.termian.mobile;

import static app.termian.mobile.MainActivity.text;
import android.app.AlertDialog;
import android.content.Intent;
import android.content.SharedPreferences;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.graphics.Canvas;
import android.graphics.Paint;
import android.graphics.RectF;
import android.net.Uri;
import android.renderscript.Allocation;
import android.renderscript.Element;
import android.renderscript.RenderScript;
import android.renderscript.ScriptIntrinsicBlur;
import android.text.InputType;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.SeekBar;
import android.widget.TextView;
import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.util.Locale;

final class MobileAppearance {
    private static final String[] NAMES={"Panels","Background","Cards","Selection","Input fields","Text","Secondary text","Accent"};
    private static final int PANEL=315, TERMINAL=316;
    private final MainActivity app;
    private final SharedPreferences prefs;
    private final Bitmap[] images=new Bitmap[2];
    private final Paint paint=new Paint(Paint.FILTER_BITMAP_FLAG);
    private final RectF bounds=new RectF();
    private final boolean[] loading=new boolean[2];
    private final int[] intensity={35,18};

    MobileAppearance(MainActivity app) {
        this.app=app;
        prefs=app.getSharedPreferences("appearance",0);
        for(int i=0;i<2;i++) {
            intensity[i]=prefs.getInt("opacity"+i,intensity[i]);
            if(image(i).isFile()) load(i,null);
        }
    }

    private File image(int i) {
        return new File(app.getNoBackupFilesDir(),i==0?"interface.png":"terminal.png");
    }

    void options(LinearLayout card) {
        card.addView(app.button(text("Color theme"),this::colors));
        card.addView(app.button(text("Interface wallpaper"),() -> wallpaper(0)));
        card.addView(app.button(text("Terminal wallpaper"),() -> wallpaper(1)));
    }

    private void colors() {
        LinearLayout form=app.column();
        EditText[] fields=new EditText[NAMES.length];
        for(int i=0;i<fields.length;i++) {
            fields[i]=app.field(form,text(NAMES[i]),prefs.getString("color"+i,""),InputType.TYPE_CLASS_TEXT|InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
            fields[i].setHint(String.format(Locale.ROOT,"#%06X",TermianStyle.defaultColor(i)&0xffffff));
        }
        SeekBar bright=slider(form,"Brightness","brightness",100,60,150);
        SeekBar saturation=slider(form,"Saturation","saturation",100,0,200);
        SeekBar panels=slider(form,"Panel transparency","transparency",0,0,80);
        AlertDialog dialog=new AlertDialog.Builder(app).setTitle(text("Color theme")).setView(app.scroll(form))
            .setPositiveButton(text("Save"),null).setNegativeButton(text("Cancel"),null)
            .setNeutralButton(text("Reset"),(d,w) -> {
                SharedPreferences.Editor edit=prefs.edit();
                for(int i=0;i<fields.length;i++) edit.remove("color"+i);
                edit.remove("brightness").remove("saturation").remove("transparency").apply();
                app.refreshColors();
            }).show();
        dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(v -> {
            SharedPreferences.Editor edit=prefs.edit();
            for(int i=0;i<fields.length;i++) {
                String value=MainActivity.value(fields[i]).trim();
                if(value.isEmpty()) edit.remove("color"+i);
                else if(value.matches("#?[0-9a-fA-F]{6}")) edit.putString("color"+i,value.startsWith("#")?value:"#"+value);
                else {fields[i].setError("#RRGGBB");fields[i].requestFocus();return;}
            }
            edit.putInt("brightness",bright.getProgress()).putInt("saturation",saturation.getProgress())
                .putInt("transparency",panels.getProgress()).apply();
            dialog.dismiss();
            app.refreshColors();
        });
    }

    int[] palette(int[] base) {
        int[] colors=base.clone();
        float b=prefs.getInt("brightness",100)/100f,s=prefs.getInt("saturation",100)/100f;
        int alpha=255-Math.round(2.55f*prefs.getInt("transparency",0));
        for(int i=0;i<NAMES.length;i++) {
            String hex=prefs.getString("color"+i,null);
            int rgb=hex==null?base[i]:android.graphics.Color.parseColor(hex);
            float gray=((rgb>>16&255)*299+(rgb>>8&255)*587+(rgb&255)*114)/1000f;
            int color=(i==0 || i==2?alpha:255)<<24;
            for(int shift=0;shift<24;shift+=8) {
                int value=Math.round((gray+((rgb>>shift&255)-gray)*s)*b);
                color|=Math.max(0,Math.min(255,value))<<shift;
            }
            colors[i]=color;
        }
        return colors;
    }

    private SeekBar slider(LinearLayout form,String title,String key,int standard,int min,int max) {
        TextView label=app.label("",14,TermianStyle.TEXT);
        form.addView(label);
        SeekBar control=new SeekBar(app);
        control.setMin(min);
        control.setMax(max);
        control.setProgress(prefs.getInt(key,standard));
        String name=text(title)+": ";
        label.setText(name+control.getProgress());
        control.setOnSeekBarChangeListener(new SeekBar.OnSeekBarChangeListener() {
            public void onStartTrackingTouch(SeekBar bar) {}
            public void onStopTrackingTouch(SeekBar bar) {}
            public void onProgressChanged(SeekBar bar,int progress,boolean user) {label.setText(name+progress);}
        });
        form.addView(control,new LinearLayout.LayoutParams(-1,app.dp(44)));
        return control;
    }

    private void wallpaper(int i) {
        if(loading[i]) {app.toast("Loading…");return;}
        LinearLayout form=app.column();
        SeekBar opacity=slider(form,"Wallpaper intensity","opacity"+i,intensity[i],0,100);
        SeekBar blur=slider(form,"Wallpaper blur","blur"+i,0,0,32);
        Runnable save=() -> {
            intensity[i]=opacity.getProgress();
            prefs.edit().putInt("opacity"+i,intensity[i]).putInt("blur"+i,blur.getProgress()).apply();
        };
        AlertDialog.Builder dialog=new AlertDialog.Builder(app)
            .setTitle(text(i==0?"Interface wallpaper":"Terminal wallpaper")).setView(app.scroll(form))
            .setPositiveButton(text("Choose image"),(d,w) -> {
                save.run();
                Intent intent=new Intent(Intent.ACTION_OPEN_DOCUMENT).setType("image/*").addCategory(Intent.CATEGORY_OPENABLE);
                intent.putExtra(Intent.EXTRA_MIME_TYPES,new String[]{"image/png","image/jpeg"});
                app.startActivityForResult(intent,i==0?PANEL:TERMINAL);
            });
        if(image(i).isFile()) dialog.setNegativeButton(text("Save"),(d,w) -> { save.run();load(i,null); })
            .setNeutralButton(text("Remove"),(d,w) -> {
                if(!image(i).delete()) {app.toast("Could not remove the wallpaper.");return;}
                images[i]=null;
                app.refreshWallpaper();
            });
        else dialog.setNegativeButton(text("Cancel"),null);
        dialog.show();
    }

    boolean result(int request,int result,Intent data) {
        if(request!=PANEL && request!=TERMINAL) return false;
        if(result==MainActivity.RESULT_OK && data!=null && data.getData()!=null && !app.privacyLocked())
            load(request==PANEL?0:1,data.getData());
        return true;
    }

    private Bitmap read(Uri uri) throws IOException {
        BitmapFactory.Options opts=new BitmapFactory.Options();
        opts.inJustDecodeBounds=true;
        try(InputStream in=app.getContentResolver().openInputStream(uri)) {
            BitmapFactory.decodeStream(in,null,opts);
        }
        if(!"image/png".equals(opts.outMimeType) && !"image/jpeg".equals(opts.outMimeType)) throw new IOException();
        opts.inJustDecodeBounds=false;
        opts.inSampleSize=1;
        while(Math.max(opts.outWidth,opts.outHeight)/opts.inSampleSize>1920) opts.inSampleSize*=2;
        try(InputStream in=app.getContentResolver().openInputStream(uri)) {
            Bitmap bitmap=BitmapFactory.decodeStream(in,null,opts);
            if(bitmap==null) throw new IOException();
            return bitmap;
        }
    }

    private Bitmap blurred(Bitmap image,int radius) {
        if(radius<=0) return image;
        RenderScript rs=RenderScript.create(app);
        try {
            Bitmap output=Bitmap.createBitmap(image.getWidth(),image.getHeight(),Bitmap.Config.ARGB_8888);
            Allocation input=Allocation.createFromBitmap(rs,image);
            Allocation result=Allocation.createTyped(rs,input.getType());
            ScriptIntrinsicBlur blur=ScriptIntrinsicBlur.create(rs,Element.U8_4(rs));
            blur.setRadius(radius>25?radius/1.414214f:radius);
            blur.setInput(input);
            blur.forEach(result);
            if(radius>25) {
                blur.setInput(result);
                blur.forEach(input);
                input.copyTo(output);
            } else result.copyTo(output);
            return output;
        } finally { rs.destroy(); }
    }

    private void load(int i,Uri uri) {
        loading[i]=true;
        new Thread(() -> {
            try {
                Bitmap bitmap=uri==null?BitmapFactory.decodeFile(image(i).getPath()):read(uri);
                if(bitmap==null) throw new IOException();
                Bitmap loaded=blurred(bitmap,prefs.getInt("blur"+i,0));
                if(uri!=null) {
                    android.util.AtomicFile file=new android.util.AtomicFile(image(i));
                    FileOutputStream out=file.startWrite();
                    try {
                        if(!bitmap.compress(Bitmap.CompressFormat.PNG,100,out)) throw new IOException();
                        file.finishWrite(out);
                    } catch(Exception e) {file.failWrite(out);throw e;}
                }
                app.runOnUiThread(() -> {
                    loading[i]=false;
                    if(app.isDestroyed()) return;
                    images[i]=loaded;
                    app.refreshWallpaper();
                });
            } catch(Exception e) {
                app.runOnUiThread(() -> {
                    loading[i]=false;
                    if(!app.isDestroyed()) app.toast("Could not read the selected item.");
                });
            }
        }).start();
    }

    void draw(Canvas canvas,int i,int w,int h) {
        Bitmap image=images[i];
        if(image==null || intensity[i]==0) return;
        float scale=Math.max((float)w/image.getWidth(),(float)h/image.getHeight());
        float dx=(w-scale*image.getWidth())/2,dy=(h-scale*image.getHeight())/2;
        bounds.set(dx,dy,w-dx,h-dy);
        paint.setAlpha(Math.round(intensity[i]*2.55f));
        canvas.drawBitmap(image,null,bounds,paint);
    }
}
