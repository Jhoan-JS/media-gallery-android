package local.ttlab.gallery;

import android.app.*;
import android.content.Context;
import android.view.*;
import android.widget.*;
import java.math.*;
import java.util.*;
import java.util.function.Consumer;
import java.util.function.Supplier;

/** Metadata-only options; applying never starts a download or model. */
final class MediaFilterDialog {
    static void show(SecureActivity a,MediaFilter current,boolean savedGrid,Consumer<MediaFilter> apply,Consumer<MediaFilter> save){
        MediaFilter chosen=current.copy();LinearLayout fields=new LinearLayout(a);fields.setOrientation(LinearLayout.VERTICAL);fields.setPadding(a.dp(24),a.dp(8),a.dp(24),a.dp(16));
        TextView error=a.text("",14,a.getColor(R.color.gallery_error));error.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);error.setVisibility(View.GONE);fields.addView(error);
        Spinner type=choice(a,fields,R.string.org_file_type,R.array.org_file_types,chosen.type);
        Spinner order=choice(a,fields,R.string.org_sort_order,R.array.org_sort_options,chosen.sort);
        Spinner archive=choice(a,fields,R.string.org_archive,R.array.org_archive_options,chosen.archive);
        Spinner watched=choice(a,fields,R.string.org_watch_status,R.array.org_watch_options,chosen.watched);
        Spinner storage=choice(a,fields,R.string.org_availability,R.array.org_availability_options,chosen.availability);storage.setEnabled(!savedGrid);
        CheckBox duplicates=new CheckBox(a);duplicates.setText(R.string.org_duplicates_only);duplicates.setMinHeight(a.dp(48));duplicates.setChecked(chosen.duplicates);fields.addView(duplicates);
        Spinner dates=choice(a,fields,R.string.org_date,R.array.org_date_options,chosen.from>0||chosen.until>0?4:0);
        long[] range={chosen.from,chosen.until};
        Button start=GalleryUi.button(a,dateLabel(a,R.string.org_date_from,range[0],false),false);
        Button end=GalleryUi.button(a,dateLabel(a,R.string.org_date_until,range[1],true),false);
        fields.addView(start,new LinearLayout.LayoutParams(-1,a.dp(48)));fields.addView(end,new LinearLayout.LayoutParams(-1,a.dp(48)));
        final int initial=dates.getSelectedItemPosition();final boolean[] first={true};dates.setOnItemSelectedListener(new AdapterView.OnItemSelectedListener(){public void onNothingSelected(AdapterView<?> p){}public void onItemSelected(AdapterView<?> p,View v,int n,long id){if(first[0]){first[0]=false;if(n==initial)return;}if(n==4)return;range[0]=range[1]=0;if(n>0){Calendar from=Calendar.getInstance();from.set(Calendar.HOUR_OF_DAY,0);from.set(Calendar.MINUTE,0);from.set(Calendar.SECOND,0);from.set(Calendar.MILLISECOND,0);Calendar until=(Calendar)from.clone();until.add(Calendar.DAY_OF_MONTH,1);if(n==3){from.set(Calendar.DAY_OF_YEAR,1);}else from.add(Calendar.DAY_OF_MONTH,n==1?-6:-29);range[0]=from.getTimeInMillis()/1000;range[1]=until.getTimeInMillis()/1000;}start.setText(dateLabel(a,R.string.org_date_from,range[0],false));end.setText(dateLabel(a,R.string.org_date_until,range[1],true));}});
        start.setOnClickListener(v->pickDate(a,start,R.string.org_date_from,range,0,dates));
        end.setOnClickListener(v->pickDate(a,end,R.string.org_date_until,range,1,dates));
        LinearLayout advanced=new LinearLayout(a);advanced.setOrientation(LinearLayout.VERTICAL);
        Spinner shape=choice(a,advanced,R.string.org_orientation,R.array.org_orientation_options,chosen.shape);
        Spinner format=choice(a,advanced,R.string.org_format,R.array.org_format_options,chosen.format);
        EditText[] bytes=numbers(a,advanced,a.getString(R.string.org_size_mib),chosen.minBytes,chosen.maxBytes,1048576);
        EditText[] seconds=numbers(a,advanced,a.getString(R.string.org_duration),chosen.minSeconds,chosen.maxSeconds,1);
        boolean expanded=chosen.shape>0||chosen.format>0||chosen.minBytes>0||chosen.maxBytes>0||chosen.minSeconds>0||chosen.maxSeconds>0;
        Button more=GalleryUi.button(a,a.getString(expanded?R.string.org_fewer_options:R.string.org_more_options),false);
        fields.addView(more,new LinearLayout.LayoutParams(-1,a.dp(48)));fields.addView(advanced);
        advanced.setVisibility(expanded?View.VISIBLE:View.GONE);
        more.setOnClickListener(v->{
            boolean show=advanced.getVisibility()!=View.VISIBLE;
            advanced.setVisibility(show?View.VISIBLE:View.GONE);
            more.setText(show?R.string.org_fewer_options:R.string.org_more_options);
        });
        Button saveFilters=GalleryUi.button(a,a.getString(R.string.org_save_filter),false);fields.addView(saveFilters,new LinearLayout.LayoutParams(-1,-2));
        ScrollView scroll=new ScrollView(a);scroll.addView(fields);
        AlertDialog dialog=new SecureDialogs.Builder(a).setTitle(R.string.org_filter_and_sort).setView(scroll)
            .setNegativeButton(R.string.org_cancel,null).setNeutralButton(R.string.org_reset,(d,w)->apply.accept(reset(current,savedGrid)))
            .setPositiveButton(R.string.org_apply,null).create();
        Supplier<MediaFilter> read=()->{
            chosen.archive=archive.getSelectedItemPosition();chosen.type=type.getSelectedItemPosition();chosen.sort=order.getSelectedItemPosition();
            chosen.watched=watched.getSelectedItemPosition();chosen.availability=savedGrid?1:storage.getSelectedItemPosition();chosen.duplicates=duplicates.isChecked();
            chosen.from=range[0];chosen.until=range[1];chosen.shape=shape.getSelectedItemPosition();chosen.format=format.getSelectedItemPosition();
            chosen.minBytes=number(bytes[0],1048576);chosen.maxBytes=number(bytes[1],1048576);chosen.minSeconds=number(seconds[0],1);chosen.maxSeconds=number(seconds[1],1);
            return chosen.copy();
        };
        saveFilters.setOnClickListener(v->submit(dialog,scroll,error,read,save));
        dialog.setOnShowListener(d->dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(v->submit(dialog,scroll,error,read,apply)));
        a.trackPrivateDialog(dialog);dialog.show();
    }
    private static MediaFilter reset(MediaFilter current,boolean savedGrid){
        MediaFilter reset=new MediaFilter();
        reset.channel=current.channel;reset.query=current.query;reset.collection=current.collection;
        reset.albumId=current.albumId;reset.tagId=current.tagId;reset.recent=current.recent;
        reset.archive=current.archive==1?1:0;
        if(current.recent)reset.sort=6;
        if(savedGrid)reset.availability=1;
        return reset;
    }
    private static void submit(AlertDialog dialog,ScrollView scroll,TextView error,Supplier<MediaFilter> read,Consumer<MediaFilter> action){
        MediaFilter filter=null;
        int message;
        try{
            filter=read.get();filter.check();
            message=conflict(filter);
        }catch(IllegalArgumentException failure){
            message=R.string.org_date_ranges_invalid;
        }
        if(message==0){dialog.dismiss();action.accept(filter);return;}
        error.setText(message);error.setVisibility(View.VISIBLE);scroll.smoothScrollTo(0,0);
    }
    private static int conflict(MediaFilter filter){
        boolean imageFormat=filter.format>0&&filter.format<=4,videoFormat=filter.format>=5;
        if((filter.type==1&&videoFormat)||(filter.type==2&&imageFormat))return R.string.org_type_format_conflict;
        if(filter.type!=1&&!imageFormat)return 0;
        if(filter.watched>0)return R.string.org_type_watched_conflict;
        if(filter.minSeconds>0||filter.maxSeconds>0)return R.string.org_type_duration_conflict;
        return 0;
    }
    private static Spinner choice(SecureActivity a,LinearLayout group,int label,int options,int selected){
        return choice(a,group,a.getString(label),a.getResources().getStringArray(options),selected);
    }
    static Spinner choice(SecureActivity a,LinearLayout group,String label,String[] options,int selected){TextView title=a.text(label,14,a.getColor(R.color.gallery_muted));title.setPadding(0,a.dp(14),0,a.dp(2));group.addView(title);Spinner spinner=new Spinner(a);spinner.setContentDescription(label);spinner.setAdapter(new ArrayAdapter<String>(a,android.R.layout.simple_spinner_dropdown_item,options));spinner.setSelection(selected);group.addView(spinner,new LinearLayout.LayoutParams(-1,a.dp(48)));return spinner;}
    private static EditText[] numbers(SecureActivity a,LinearLayout group,String label,long min,long max,long unit){TextView title=a.text(label,14,a.getColor(R.color.gallery_muted));title.setPadding(0,a.dp(16),0,0);group.addView(title);LinearLayout row=new LinearLayout(a);EditText[] inputs=new EditText[2];for(int n=0;n<2;n++){EditText input=new EditText(a);input.setSingleLine(true);input.setInputType(android.text.InputType.TYPE_CLASS_NUMBER|(unit>1?android.text.InputType.TYPE_NUMBER_FLAG_DECIMAL:0));input.setHint(n==0?R.string.org_minimum:R.string.org_maximum);input.setContentDescription(a.getString(n==0?R.string.org_minimum_for:R.string.org_maximum_for,label));input.setImportantForAutofill(View.IMPORTANT_FOR_AUTOFILL_NO);long value=n==0?min:max;if(value>0)input.setText(BigDecimal.valueOf(value).divide(BigDecimal.valueOf(unit),6,RoundingMode.HALF_UP).stripTrailingZeros().toPlainString());row.addView(input,new LinearLayout.LayoutParams(0,a.dp(56),1));inputs[n]=input;}group.addView(row);return inputs;}
    private static long number(EditText input,long unit){String text=input.getText().toString().trim().replace(',','.');if(text.isEmpty())return 0;try{return new BigDecimal(text).multiply(BigDecimal.valueOf(unit)).setScale(0,RoundingMode.HALF_UP).longValueExact();}catch(ArithmeticException failure){throw new IllegalArgumentException(failure);}}
    private static String dateLabel(Context context,int label,long seconds,boolean exclusive){
        String date=seconds==0?context.getString(R.string.org_any_date):
            android.text.format.DateFormat.getMediumDateFormat(context).format(new Date(seconds*1000-(exclusive?1:0)));
        return context.getString(R.string.org_date_boundary,context.getString(label),date);
    }
    private static void pickDate(SecureActivity a,Button button,int label,long[] range,int index,Spinner presets){Calendar calendar=Calendar.getInstance();if(range[index]>0)calendar.setTimeInMillis(range[index]*1000-(index==1?1:0));DatePickerDialog picker=new SecureDialogs.DatePicker(a,(view,year,month,day)->{Calendar selected=Calendar.getInstance();selected.clear();selected.set(year,month,day);if(index==1)selected.add(Calendar.DAY_OF_MONTH,1);range[index]=selected.getTimeInMillis()/1000;presets.setSelection(4);button.setText(dateLabel(a,label,range[index],index==1));},calendar.get(Calendar.YEAR),calendar.get(Calendar.MONTH),calendar.get(Calendar.DAY_OF_MONTH));Calendar first=Calendar.getInstance();first.clear();first.set(1970,0,1);picker.getDatePicker().setMinDate(first.getTimeInMillis());picker.setButton(AlertDialog.BUTTON_NEUTRAL,a.getString(R.string.org_remove),(dialog,which)->{range[index]=0;presets.setSelection(4);button.setText(dateLabel(a,label,0,index==1));});picker.show();}
}
